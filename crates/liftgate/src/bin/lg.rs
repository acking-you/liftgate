#[path = "../entry.rs"]
mod entry;

fn main() -> std::process::ExitCode {
    entry::run()
}
