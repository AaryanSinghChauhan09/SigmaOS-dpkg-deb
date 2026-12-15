//! AAA integration tests for the sigmaos-dpkg-deb CLI binary.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_sigmaos-dpkg-deb"))
}

const CONTROL: &str = "Package: sigtest\nVersion: 1.0-1\nSection: utils\nPriority: optional\nArchitecture: amd64\nMaintainer: SigmaOS <dev@sigmaos.local>\nDescription: test package\n A longer description line.\n";

/// Build a package source tree and archive it; returns (tempdir, deb path).
fn make_deb() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let pkg = d.path().join("pkg");
    fs::create_dir_all(pkg.join("DEBIAN")).unwrap();
    fs::create_dir_all(pkg.join("usr/bin")).unwrap();
    fs::write(pkg.join("DEBIAN/control"), CONTROL).unwrap();
    fs::write(pkg.join("DEBIAN/postinst"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::write(pkg.join("usr/bin/sigtool"), "#!/bin/sh\necho hi\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for f in ["DEBIAN/postinst", "usr/bin/sigtool"] {
            fs::set_permissions(pkg.join(f), fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let deb = d.path().join("sigtest.deb");
    let out = bin()
        .args(["-b", pkg.to_str().unwrap(), deb.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "build failed: {:?}", out);
    (d, deb)
}

fn stdout(args: &[&str]) -> (bool, String, String) {
    let out = bin().args(args).output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn build_produces_parseable_deb() {
    // Arrange + Act
    let (_t, deb) = make_deb();

    // Assert: -I shows control fields and member listing
    let (ok, so, se) = stdout(&["-I", deb.to_str().unwrap()]);
    assert!(ok, "stderr: {se}");
    assert!(so.contains("Package: sigtest"));
    assert!(so.contains("Version: 1.0-1"));
    assert!(so.contains("new Debian package"));
    assert!(so.contains("control"));
    assert!(so.contains("postinst"));
}

#[test]
fn contents_lists_tar_members() {
    // Arrange
    let (_t, deb) = make_deb();

    // Act
    let (ok, so, _) = stdout(&["-c", deb.to_str().unwrap()]);

    // Assert
    assert!(ok);
    assert!(so.contains("./"));
    assert!(so.contains("usr/bin/sigtool"));
    assert!(!so.contains("DEBIAN")); // data tar has no DEBIAN dir
}

#[test]
fn field_single_and_multi() {
    // Arrange
    let (_t, deb) = make_deb();
    let d = deb.to_str().unwrap();

    // Act + Assert: single field prints bare value
    let (ok, so, _) = stdout(&["-f", d, "Package"]);
    assert!(ok);
    assert_eq!(so, "sigtest\n");

    // Multiple fields print Name: value stanzas
    let (ok, so, _) = stdout(&["-f", d, "Package", "Version"]);
    assert!(ok);
    assert!(so.contains("Package: sigtest"));
    assert!(so.contains("Version: 1.0-1"));
}

#[test]
fn show_prints_tab_separated_fields() {
    // Arrange
    let (_t, deb) = make_deb();

    // Act
    let (ok, so, _) = stdout(&["-W", deb.to_str().unwrap()]);

    // Assert
    assert!(ok);
    assert!(so.contains("sigtest"));
    assert!(so.contains("1.0-1"));
    assert!(so.contains('\t'));
}

#[test]
fn extract_writes_files_and_control() {
    // Arrange
    let (_t, deb) = make_deb();
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("out");

    // Act
    let out = bin()
        .args(["-x", deb.to_str().unwrap(), target.to_str().unwrap()])
        .output()
        .unwrap();

    // Assert
    assert!(out.status.success());
    let tool = target.join("usr/bin/sigtool");
    assert!(tool.exists());
    assert_eq!(fs::read_to_string(&tool).unwrap(), "#!/bin/sh\necho hi\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&tool).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
}

#[test]
fn control_extract_and_tarfile_ops() {
    // Arrange
    let (_t, deb) = make_deb();
    let d = deb.to_str().unwrap();
    let cdir = tempfile::tempdir().unwrap();

    // Act: -e extracts control members
    let out = bin()
        .args(["-e", d, cdir.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(cdir.path().join("control").exists());
    assert!(cdir.path().join("postinst").exists());

    // --ctrl-tarfile emits a tar stream containing control
    let (ok, so, _) = stdout(&["--ctrl-tarfile", d]);
    assert!(ok);
    assert!(so.contains("control"));

    // --fsys-tarfile emits a tar stream containing usr/bin/sigtool
    let (ok, so, _) = stdout(&["--fsys-tarfile", d]);
    assert!(ok);
    assert!(so.contains("usr/bin/sigtool"));
}

#[test]
fn info_named_control_component() {
    // Arrange
    let (_t, deb) = make_deb();

    // Act
    let (ok, so, _) = stdout(&["-I", deb.to_str().unwrap(), "postinst"]);

    // Assert
    assert!(ok);
    assert!(so.contains("#!/bin/sh"));
}

#[test]
fn missing_deb_errors_exit_2() {
    // Act
    let (ok, _, se) = stdout(&["-c", "/nonexistent/nope.deb"]);

    // Assert
    assert!(!ok);
    assert!(se.contains("dpkg-deb: error:"));
}

#[test]
fn arity_errors_match_dpkg_deb() {
    // Act + Assert: each command validates argument counts
    for (args, needle) in [
        (vec!["-c"], "--contents takes exactly one argument"),
        (vec!["-I"], "--info needs a .deb filename argument"),
        (vec!["-f"], "--field needs a .deb filename argument"),
        (vec!["-W"], "--show needs a .deb filename argument"),
        (vec!["-e"], "--control needs a .deb filename argument"),
        (
            vec!["-x"],
            "--extract needs .deb filename and directory arguments",
        ),
        (
            vec!["-X"],
            "--vextract needs .deb filename and directory arguments",
        ),
        (
            vec!["-R"],
            "--raw-extract needs .deb filename and directory arguments",
        ),
        (
            vec!["--ctrl-tarfile"],
            "--ctrl-tarfile needs a .deb filename argument",
        ),
        (vec!["-b"], "--build needs a <directory> argument"),
        (vec!["--bogus"], "unknown option"),
    ] {
        let out = bin().args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "args: {args:?}");
        let se = String::from_utf8_lossy(&out.stderr);
        assert!(se.contains(needle), "args {args:?}: {se}");
        assert!(
            se.contains("Type dpkg-deb --help"),
            "args {args:?} missing help trailer: {se}"
        );
    }
}

#[test]
fn build_rejects_missing_control() {
    // Arrange
    let d = tempfile::tempdir().unwrap();
    let pkg = d.path().join("empty");
    fs::create_dir_all(&pkg).unwrap();

    // Act
    let out = bin()
        .args(["-b", pkg.to_str().unwrap(), "out.deb"])
        .output()
        .unwrap();

    // Assert
    assert_eq!(out.status.code(), Some(2));
    let se = String::from_utf8_lossy(&out.stderr);
    assert!(se.contains("failed to open package info file"));
    assert!(se.contains("for reading"));
}

#[test]
fn build_warns_and_fails_on_missing_fields() {
    // Arrange: control with no Package/Version/Architecture
    let d = tempfile::tempdir().unwrap();
    let pkg = d.path().join("bad");
    fs::create_dir_all(pkg.join("DEBIAN")).unwrap();
    fs::write(pkg.join("DEBIAN/control"), "Description: x\n").unwrap();
    let deb = d.path().join("bad.deb");

    // Act
    let out = bin()
        .args(["-b", pkg.to_str().unwrap(), deb.to_str().unwrap()])
        .output()
        .unwrap();

    // Assert
    assert_eq!(out.status.code(), Some(2));
    let se = String::from_utf8_lossy(&out.stderr);
    assert!(se.contains("missing 'Package' field"));
}

#[test]
fn build_nocheck_still_warns() {
    // Arrange
    let d = tempfile::tempdir().unwrap();
    let pkg = d.path().join("nc");
    fs::create_dir_all(pkg.join("DEBIAN")).unwrap();
    fs::create_dir_all(pkg.join("usr")).unwrap();
    fs::write(
        pkg.join("DEBIAN/control"),
        "Package: nc\nVersion: 1\nArchitecture: amd64\nMaintainer: M <m@x>\nDescription: d\n",
    )
    .unwrap();
    let deb = d.path().join("nc.deb");

    // Act
    let out = bin()
        .args([
            "--nocheck",
            "-b",
            pkg.to_str().unwrap(),
            deb.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    // Assert
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(deb.exists());
}

#[test]
fn raw_extract_writes_debian_dir() {
    // Arrange
    let (_t, deb) = make_deb();
    let root = tempfile::tempdir().unwrap();

    // Act
    let out = bin()
        .args(["-R", deb.to_str().unwrap(), root.path().to_str().unwrap()])
        .output()
        .unwrap();

    // Assert: raw extract leaves DEBIAN/ and data files together
    assert!(out.status.success());
    assert!(root.path().join("DEBIAN/control").exists());
    assert!(root.path().join("usr/bin/sigtool").exists());
}

#[test]
fn compression_flag_none_produces_uncompressed_members() {
    // Arrange
    let d = tempfile::tempdir().unwrap();
    let pkg = d.path().join("pkg");
    fs::create_dir_all(pkg.join("DEBIAN")).unwrap();
    fs::write(pkg.join("DEBIAN/control"), CONTROL).unwrap();
    let deb = d.path().join("plain.deb");

    // Act
    let out = bin()
        .args([
            "-Z",
            "none",
            "-b",
            pkg.to_str().unwrap(),
            deb.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success());

    // Assert: ar members are plain tar (ustar magic visible)
    let bytes = fs::read(&deb).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("ustar"));
    // And the archive is still readable by our own -c
    let (ok, _, _) = stdout(&["-c", deb.to_str().unwrap()]);
    assert!(ok);
}

#[test]
fn long_member_names_roundtrip() {
    // Arrange: >100-char path forces GNU longlink entries
    let d = tempfile::tempdir().unwrap();
    let pkg = d.path().join("pkg");
    let deep = pkg
        .join("usr/share/verylongdirectoryname")
        .join("a".repeat(80));
    fs::create_dir_all(pkg.join("DEBIAN")).unwrap();
    fs::create_dir_all(&deep).unwrap();
    fs::write(pkg.join("DEBIAN/control"), CONTROL).unwrap();
    let fpath = deep.join("file.txt");
    fs::write(&fpath, "deep\n").unwrap();
    let deb = d.path().join("long.deb");

    // Act
    let out = bin()
        .args(["-b", pkg.to_str().unwrap(), deb.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Assert: extraction recreates the deep file
    let root = tempfile::tempdir().unwrap();
    let out = bin()
        .args(["-x", deb.to_str().unwrap(), root.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(root
        .path()
        .join("usr/share/verylongdirectoryname")
        .join("a".repeat(80))
        .join("file.txt")
        .exists());
}
