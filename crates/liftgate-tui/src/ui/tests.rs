use super::*;

#[test]
fn formats_durations_tokens_and_relative_timestamps_cleanly() {
    assert_eq!(format_duration_secs(9), "9s");
    assert_eq!(format_duration_secs(125), "2m 05s");
    assert_eq!(format_duration_secs(7_380), "2h 03m");

    assert_eq!(format_tokens(0), "0");
    assert_eq!(format_tokens(999), "999");
    assert_eq!(format_tokens(12_500), "12.5k");
    assert_eq!(format_tokens(1_500_000), "1.50M");

    assert_eq!(format_relative_ms(10_000, 12_000), "just now");
    assert_eq!(format_relative_ms(10_000, 40_000), "30s ago");
    assert_eq!(format_relative_ms(10_000, 190_000), "3m ago");
    assert_eq!(format_utc_hms(0), "00:00:00Z");
}

#[test]
fn renders_transfer_progress_lines_with_bar_rate_and_eta() {
    let checking = TransferProgress::checking("Querying GitHub Releases…");
    let lines_chk = format_transfer_lines(&checking, 0, 100, false);
    assert_eq!(lines_chk.len(), 1);
    assert!(lines_chk[0].contains("[1/6]"));
    assert!(!lines_chk[0].contains("\x1b["));

    let downloading = TransferProgress {
        stage: TransferStage::Downloading,
        message: "Downloading cli_windows_x64.exe…".to_owned(),
        asset_name: Some("cli_windows_x64.exe".to_owned()),
        target_version: Some("v1.5.11".to_owned()),
        downloaded_bytes: 120 * 1024 * 1024,
        total_bytes: Some(240 * 1024 * 1024),
        bytes_per_sec: 16.0 * 1024.0 * 1024.0,
        eta_secs: Some(8),
    };
    let lines_dl = format_transfer_lines(&downloading, 2, 100, true);
    assert_eq!(lines_dl.len(), 2);
    assert!(lines_dl[0].contains("cli_windows_x64.exe (v1.5.11)"));
    assert!(lines_dl[1].contains("50.0%"));
    assert!(lines_dl[1].contains("16.00 MiB/s"));
    assert!(lines_dl[1].contains("ETA 8s"));

    let unknown = TransferProgress {
        total_bytes: None,
        eta_secs: None,
        ..downloading
    };
    let lines_narrow = format_transfer_lines(&unknown, 5, 48, false);
    assert_eq!(lines_narrow.len(), 2);
    assert!(lines_narrow[1].contains("16.00 MiB/s"));
}
