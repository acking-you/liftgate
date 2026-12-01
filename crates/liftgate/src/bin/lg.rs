#[tokio::main]
async fn main() -> std::process::ExitCode {
    liftgate_tui::entry().await
}
