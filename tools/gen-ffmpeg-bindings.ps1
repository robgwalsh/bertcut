#Requires -Version 7
# Regenerates src/crates/bc-ffmpeg-sys/src/generated/*.rs from FFmpeg's headers.
#
# The output is checked in, so nothing here runs in a normal build or in CI: tools/ffmpeg holds only
# the DLLs, and a build that needed headers and libclang would need both on every machine. Run this
# when the FFmpeg line moves (tools/fetch-ffmpeg.ps1's $Version), and review the diff - a struct
# whose layout moved is the whole reason to look.
#
#   -Include    the include\ directory of the matching BtbN "shared" archive (the one fetch-ffmpeg.ps1
#               downloads has it beside bin\; that script keeps only bin\)
#   -LibClang   a directory holding libclang.dll (LLVM's, or the one in the `libclang` pip package)
#
# Needs bindgen on PATH: cargo install bindgen-cli --locked
#
# One run per library, because bindgen's dynamic-loading mode makes one struct around one DLL. The
# types are generated once, on their own, and every library's file names them through `use`.
param(
    [Parameter(Mandatory)] [string] $Include,
    [Parameter(Mandatory)] [string] $LibClang,
    [string] $Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
)
$ErrorActionPreference = "Stop"

$env:LIBCLANG_PATH = (Resolve-Path $LibClang).Path
$Include = (Resolve-Path $Include).Path
$out = Join-Path $Root "src\crates\bc-ffmpeg-sys\src\generated"
New-Item -ItemType Directory -Force $out | Out-Null

$header = Join-Path ([IO.Path]::GetTempPath()) "bc-ffmpeg-wrapper-$PID.h"
@'
#include <libavformat/avformat.h>
#include <libavcodec/avcodec.h>
#include <libavutil/avutil.h>
#include <libavutil/channel_layout.h>
#include <libavutil/frame.h>
#include <libavutil/imgutils.h>
#include <libavutil/log.h>
#include <libavutil/mathematics.h>
#include <libavutil/mem.h>
#include <libavutil/error.h>
#include <libswscale/swscale.h>
#include <libswresample/swresample.h>
'@ | Set-Content $header

$libraries = [ordered]@{
    avformat   = @{ Struct = "AvFormat"; Functions = @(
            "avformat_open_input", "avformat_find_stream_info", "avformat_close_input",
            "av_find_best_stream", "av_read_frame", "av_seek_frame") }
    avcodec    = @{ Struct = "AvCodec"; Functions = @(
            "avcodec_version", "avcodec_alloc_context3", "avcodec_parameters_to_context", "avcodec_open2",
            "avcodec_flush_buffers", "avcodec_free_context", "avcodec_send_packet", "avcodec_receive_frame",
            "av_packet_alloc", "av_packet_free", "av_packet_unref") }
    avutil     = @{ Struct = "AvUtil"; Functions = @(
            "av_frame_alloc", "av_frame_free", "av_malloc", "av_free", "av_image_get_buffer_size",
            "av_image_fill_arrays", "av_log_set_level", "av_strerror", "av_rescale_rnd",
            "av_channel_layout_default", "av_channel_layout_uninit") }
    swscale    = @{ Struct = "SwScale"; Functions = @("sws_getContext", "sws_scale", "sws_freeContext") }
    swresample = @{ Struct = "SwResample"; Functions = @(
            "swr_alloc_set_opts2", "swr_init", "swr_convert", "swr_get_delay", "swr_free") }
}

# Everything a signature above names, and everything the decoders reach into. Allowlisting is
# recursive, so a struct brings what its fields are made of.
$types = @(
    "AVFormatContext", "AVStream", "AVCodecContext", "AVCodec", "AVCodecParameters", "AVFrame", "AVPacket",
    "AVRational", "AVChannelLayout", "AVDictionary", "AVInputFormat", "SwsContext", "SwrContext",
    "AVMediaType", "AVPixelFormat", "AVSampleFormat", "AVRounding", "SwsFlags", "SwsFilter")
$vars = @(
    "AV_TIME_BASE", "AV_LOG_ERROR", "AV_LOG_QUIET", "AVSEEK_FLAG_BACKWARD", "FF_THREAD_FRAME", "FF_THREAD_SLICE",
    "AV_ERROR_MAX_STRING_SIZE", "LIBAVCODEC_VERSION_MAJOR")

$common = @(
    "--rust-edition", "2024", "--rust-target", "1.85", "--no-doc-comments", "--no-prepend-enum-name",
    "--default-enum-style", "consts", "--no-derive-debug", "--merge-extern-blocks", "--wrap-unsafe-ops")
# libclang from pip brings no C runtime headers and does not go looking for Visual Studio's, so
# they are named: the newest MSVC toolset's, and the newest Windows SDK's ucrt and shared ones.
$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
$vs = & $vswhere -latest -products * -property installationPath
$msvc = Get-ChildItem (Join-Path $vs "VC\Tools\MSVC") | Sort-Object { [version]$_.Name } | Select-Object -Last 1
$sdk = Get-ChildItem (Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\Include") |
    Where-Object { Test-Path (Join-Path $_.FullName "ucrt") } | Sort-Object { [version]$_.Name } | Select-Object -Last 1
$clang = @(
    "--", "--target=x86_64-pc-windows-msvc", "-I$Include",
    "-isystem", (Join-Path $msvc.FullName "include"),
    "-isystem", (Join-Path $sdk.FullName "ucrt"),
    "-isystem", (Join-Path $sdk.FullName "shared"),
    "-isystem", (Join-Path $sdk.FullName "um"))
$lints = "#![allow(non_upper_case_globals, non_camel_case_types, non_snake_case, dead_code, clippy::all)]"

function Invoke-Bindgen([string] $target, [string[]] $arguments) {
    & bindgen $header -o $target @common @arguments @clang
    if ($LASTEXITCODE -ne 0) { throw "bindgen failed for $target" }
}

try {
    $typeArgs = @("--raw-line", $lints, "--ignore-functions")
    foreach ($t in $types) { $typeArgs += @("--allowlist-type", $t) }
    foreach ($v in $vars) { $typeArgs += @("--allowlist-var", $v) }
    Invoke-Bindgen (Join-Path $out "types.rs") $typeArgs

    foreach ($name in $libraries.Keys) {
        $lib = $libraries[$name]
        $libArgs = @(
            "--raw-line", $lints, "--raw-line", "use super::types::*;",
            "--dynamic-loading", $lib.Struct, "--dynamic-link-require-all",
            "--blocklist-type", ".*", "--blocklist-var", ".*")
        foreach ($f in $lib.Functions) { $libArgs += @("--allowlist-function", $f) }
        Invoke-Bindgen (Join-Path $out "$name.rs") $libArgs
    }
}
finally {
    Remove-Item $header -ErrorAction SilentlyContinue
}

Get-ChildItem $out | ForEach-Object { "{0,-16} {1,7} bytes" -f $_.Name, $_.Length }
