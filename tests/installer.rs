//! Runs the real install/uninstall scripts against temporary directories only (Windows PowerShell 5.1).
#![cfg(windows)]
use std::path::Path;
use std::process::Command;

fn ps(script: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script)
        .args(args)
        .output()
        .expect("powershell");
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

fn shortcut_info(lnk: &Path) -> String {
    let cmd = format!("$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}'); \"$($s.TargetPath)|$($s.Arguments)\"", lnk.display());
    let out = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &cmd]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn shortcut_is_created_only_on_request_in_the_given_folder_and_removed_by_uninstall() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts");
    let tmp = tempfile::tempdir().unwrap();
    let (install_dir, shortcuts) = (tmp.path().join("install"), tmp.path().join("shortcuts"));
    let src = tmp.path().join("agentterm.exe");
    std::fs::write(&src, b"MZ stand-in").unwrap();
    let (i, s, d) = (install_dir.to_str().unwrap(), src.to_str().unwrap(), shortcuts.to_str().unwrap());

    // Without the option: no shortcut and no folder is created.
    let (ok, log) = ps(&root.join("install.ps1"), &["-InstallDir", i, "-Source", s, "-ShortcutDir", d, "-Force"]);
    assert!(ok, "{log}");
    assert!(install_dir.join("agentterm.exe").is_file());
    assert!(!shortcuts.exists(), "no shortcut unless -DesktopShortcut is given");

    let (ok, log) = ps(&root.join("install.ps1"), &["-InstallDir", i, "-Source", s, "-ShortcutDir", d, "-DesktopShortcut", "-Force"]);
    assert!(ok, "{log}");
    let lnk = shortcuts.join("AgentTerm.lnk");
    assert!(lnk.is_file(), "{log}");
    let info = shortcut_info(&lnk);
    let target_exe = install_dir.join("agentterm.exe");
    assert!(info.contains(target_exe.to_str().unwrap()), "shortcut points at the installed exe (directly or via wt.exe new-tab): {info}");
    if info.to_lowercase().contains("wt.exe") {
        assert!(info.contains("new-tab"), "{info}");
    }

    let (ok, log) = ps(&root.join("uninstall.ps1"), &["-InstallDir", i, "-RemoveShortcut", "-ShortcutDir", d]);
    assert!(ok, "{log}");
    assert!(!lnk.exists() && !install_dir.join("agentterm.exe").exists());
}

#[test]
fn upgrade_replaces_the_exe_keeps_a_backup_leaves_user_data_alone_and_repoints_a_stale_shortcut() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts");
    let tmp = tempfile::tempdir().unwrap();
    let (install_dir, shortcuts) = (tmp.path().join("install"), tmp.path().join("shortcuts"));
    let data = tmp.path().join("AgentTerm-data");
    std::fs::create_dir_all(&data).unwrap();
    // Everything a v0.2.0 user has on disk; the installer must never read or write any of it.
    let user_files = [
        ("config.toml", "# keep me\nmetadata_only = false\n"),
        ("user.db", "favorites+aliases"),
        ("workspaces.json", "{\"workspaces\":[]}"),
        ("registry.db", "launch records"),
        ("themes.toml", "[theme]"),
    ];
    for (n, c) in user_files {
        std::fs::write(data.join(n), c).unwrap();
    }
    let (v020, v021) = (tmp.path().join("v020.exe"), tmp.path().join("v021.exe"));
    std::fs::write(&v020, b"MZ version 0.2.0").unwrap();
    std::fs::write(&v021, b"MZ version 0.2.1").unwrap();
    let (i, d) = (install_dir.to_str().unwrap(), shortcuts.to_str().unwrap());

    let (ok, log) = ps(
        &root.join("install.ps1"),
        &["-InstallDir", i, "-Source", v020.to_str().unwrap(), "-ShortcutDir", d, "-DesktopShortcut", "-Force"],
    );
    assert!(ok, "{log}");
    // A stale shortcut from some other location is replaced by the upgrade.
    let lnk = shortcuts.join("AgentTerm.lnk");
    let stale = tmp.path().join("old-location").join("agentterm.exe");
    let set = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}'); $s.TargetPath='{}'; $s.Arguments=''; $s.Save()",
        lnk.display(),
        stale.display()
    );
    assert!(Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &set]).status().unwrap().success());
    assert!(shortcut_info(&lnk).contains("old-location"));

    // Upgrade (no -Force): the old exe is backed up, the new one installed, the shortcut re-pointed.
    let (ok, log) =
        ps(&root.join("install.ps1"), &["-InstallDir", i, "-Source", v021.to_str().unwrap(), "-ShortcutDir", d, "-DesktopShortcut"]);
    assert!(ok, "{log}");
    assert_eq!(std::fs::read(install_dir.join("agentterm.exe")).unwrap(), b"MZ version 0.2.1");
    assert_eq!(std::fs::read(install_dir.join("agentterm.exe.bak")).unwrap(), b"MZ version 0.2.0");
    let info = shortcut_info(&lnk);
    assert!(info.contains(install_dir.join("agentterm.exe").to_str().unwrap()) && !info.contains("old-location"), "{info}");
    for (n, c) in user_files {
        assert_eq!(std::fs::read_to_string(data.join(n)).unwrap(), c, "{n} must be untouched by an upgrade");
    }

    // A failed upgrade (missing source) leaves the working installation exactly as it was.
    let (ok, _) =
        ps(&root.join("install.ps1"), &["-InstallDir", i, "-Source", tmp.path().join("missing.exe").to_str().unwrap(), "-ShortcutDir", d]);
    assert!(!ok);
    assert_eq!(std::fs::read(install_dir.join("agentterm.exe")).unwrap(), b"MZ version 0.2.1");
}
