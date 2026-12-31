//! Holds the reported capabilities to what the machine will actually do.
//!
//! These pass on a machine with an NVIDIA card and on one with no GPU at all, which is the
//! point of them: the bug they exist for reported NVENC and CUDA everywhere, because
//! `-encoders` and `-hwaccels` describe the build rather than the hardware. It exported fine
//! on the development machine and failed on every other one, and nothing in the suite
//! noticed until CI ran on a runner without a card.

use std::path::Path;
use std::time::Duration;

use crate::support::Scratch;

fn run(exe: &Path, args: &[&str]) -> Option<i32> {
    let captured =
        bc_media::process::run(exe, args, Duration::from_secs(120)).expect("ffmpeg should start");
    captured.status.and_then(|status| status.code())
}

/// Every H.264 encoder reported must encode a frame. This is the assertion that would have
/// failed on the GitHub runner before the probe existed.
#[test]
fn every_reported_h264_encoder_can_encode_a_frame() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let runtime = scratch.runtime;

    let candidates = [
        "h264_nvenc",
        "h264_qsv",
        "h264_amf",
        "libx264",
        "libopenh264",
    ];

    for encoder in candidates
        .into_iter()
        .filter(|name| runtime.capabilities().has(name))
    {
        let exit = run(
            &runtime.ffmpeg_path(),
            &[
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=256x256:r=25:d=0.04",
                "-c:v",
                encoder,
                "-frames:v",
                "1",
                "-f",
                "null",
                "-",
            ],
        );

        assert_eq!(
            Some(0),
            exit,
            "{encoder} is reported as available but exited {exit:?}."
        );
    }
}

/// An encoder is always left to fall back to, whatever the hardware turns out to be —
/// otherwise narrowing the set would swap a broken export for no export at all.
#[test]
fn some_h264_encoder_always_survives_the_probe() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let capabilities = scratch.runtime.capabilities();

    // Errs if nothing is usable, which is the failure this is guarding against.
    let encoder = capabilities
        .select_video_encoder()
        .expect("some encoder should survive");

    assert!(capabilities.has(encoder.name()));
}

/// `-hwaccel cuda` is only asked for when a CUDA device actually opens. Reporting it off a
/// listing is what put `-hwaccel cuda` on every export and killed all three end-to-end
/// tests on a runner with no card.
#[test]
fn cuda_is_only_reported_when_a_device_opens() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let runtime = scratch.runtime;
    if !runtime.capabilities().has_cuda_hwaccel {
        return; // No CUDA device on this machine.
    }

    let exit = run(
        &runtime.ffmpeg_path(),
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-init_hw_device",
            "cuda",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:r=25:d=0.04",
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ],
    );

    assert_eq!(Some(0), exit);
}
