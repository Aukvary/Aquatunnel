#![forbid(unsafe_code)]

fn main() -> std::process::ExitCode {
    if let Err(err) = aquatunnel_daemon::backend::run() {
        eprintln!("aquatunnel-daemon: {err}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
