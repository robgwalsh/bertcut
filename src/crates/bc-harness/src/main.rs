//! `bertcut-harness`: runs a script against the editor with nothing on screen.

use std::io::{Read, Write};
use std::time::Duration;

use bc_core::session::app_paths;
use bc_harness::options::{self, Parsed, exit};
use bc_harness::runner::ScriptRunner;
use bc_harness::session::Session;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::GetDpiForSystem;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // SAFETY: no arguments.
    let now = unsafe { GetLocalTime() };
    let stamp = format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    );

    let parsed = options::parse(&args, &stamp, &std::env::temp_dir(), || {
        let mut text = String::new();
        let _ = std::io::stdin().read_to_string(&mut text);
        text
    });

    let options = match parsed {
        Parsed::Run(options) => options,
        Parsed::Exit { message, code } => {
            println!("{message}");
            std::process::exit(code);
        }
    };

    // Set before anything touches a store, and before there is a second thread to read the
    // environment while it changes: every path in the app reads this on access, so a run
    // cannot inherit the user's sessions or overwrite their key bindings.
    // SAFETY: this is still the only thread.
    unsafe { std::env::set_var(app_paths::OVERRIDE_VARIABLE, &options.state_dir) };

    // Nothing here has a window the user could find and close, so a run that wedges would sit
    // in the background forever. The watchdog is what makes an invisible process safe to start.
    let timeout = options.timeout_seconds;

    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(timeout));

        println!("FAIL watchdog — nothing finished within {timeout}s.");
        let _ = std::io::stdout().flush();
        std::process::exit(exit::TIMEOUT);
    });

    let _ = std::fs::create_dir_all(&options.output_dir);
    println!("# out:   {}", options.output_dir.display());
    println!("# state: {}", options.state_dir.display());

    // SAFETY: no arguments.
    let system_scale = f64::from(unsafe { GetDpiForSystem() }) / 96.0;

    let code = match Session::start(&options, system_scale) {
        Ok(mut session) => {
            let mut output = std::io::stdout();
            let code = ScriptRunner::new(&mut session, &options, &mut output).run();

            session.close();
            code
        }
        Err(why) => {
            println!("FAIL harness — {why}");
            exit::ENVIRONMENT
        }
    };

    if !options.keep_state
        && options.state_dir.is_dir()
        && let Err(error) = std::fs::remove_dir_all(&options.state_dir)
    {
        println!("# could not remove the scratch state directory: {error}");
    }

    let _ = std::io::stdout().flush();

    // Decoder and pump threads may still be winding down, and a harness that does not come
    // back is worse than one that fails, so the exit is explicit.
    std::process::exit(code);
}
