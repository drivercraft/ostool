//! Device tree validation and host-side overlay application helpers.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context as _, anyhow};

const FDT_MAGIC: [u8; 4] = [0xd0, 0x0d, 0xfe, 0xed];
const FDT_HEADER_LEN: usize = 40;

pub(crate) fn normalize_dtb_overlays(
    overlays: &mut [String],
    config_name: &str,
) -> anyhow::Result<()> {
    for overlay in overlays {
        let trimmed = overlay.trim();
        anyhow::ensure!(
            !trimmed.is_empty(),
            "`dtb_overlays` entries must not be empty in {config_name}"
        );
        if trimmed.len() != overlay.len() {
            *overlay = trimmed.to_string();
        }
    }
    Ok(())
}

pub(crate) fn overlay_paths(overlays: &[String]) -> Vec<PathBuf> {
    overlays.iter().map(PathBuf::from).collect()
}

pub(crate) fn overlaid_dtb_output_path(
    output_dir: &Path,
    file_name: &str,
    prefix: &str,
) -> PathBuf {
    let base_name = Path::new(file_name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("board.dtb");
    output_dir.join(format!("{prefix}{base_name}"))
}

pub(crate) fn validate_dtb_bytes(bytes: &[u8], label: &str) -> anyhow::Result<()> {
    anyhow::ensure!(!bytes.is_empty(), "{label} is empty");
    anyhow::ensure!(
        bytes.len() >= FDT_HEADER_LEN && bytes[..4] == FDT_MAGIC,
        "{label} is not a valid flattened device tree blob"
    );
    let total_size = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    anyhow::ensure!(
        total_size >= FDT_HEADER_LEN && total_size <= bytes.len(),
        "{label} has invalid FDT total size {total_size} (file size {})",
        bytes.len()
    );
    Ok(())
}

pub(crate) fn ensure_http_boot_dtb_size(bytes: &[u8], label: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        bytes.len() <= httpboot_protocol::MAX_HTTP_BOOT_DTB_BYTES,
        "{label} exceeds HTTP Boot loader limit ({} > {} bytes)",
        bytes.len(),
        httpboot_protocol::MAX_HTTP_BOOT_DTB_BYTES
    );
    Ok(())
}

/// Applies ordered device tree overlay blobs to `base_dtb` using host `fdtoverlay`.
pub(crate) fn apply_dtb_overlays(
    base_dtb: &[u8],
    overlay_paths: &[PathBuf],
) -> anyhow::Result<Vec<u8>> {
    validate_dtb_bytes(base_dtb, "base DTB")?;
    if overlay_paths.is_empty() {
        return Ok(base_dtb.to_vec());
    }
    for overlay in overlay_paths {
        anyhow::ensure!(
            overlay.is_file(),
            "DTB overlay file does not exist: {}",
            overlay.display()
        );
    }

    let temp =
        tempfile::tempdir().context("failed to create temporary directory for fdtoverlay")?;
    let base_path = temp.path().join("base.dtb");
    let output_path = temp.path().join("merged.dtb");
    std::fs::write(&base_path, base_dtb)
        .with_context(|| format!("failed to write temporary base DTB {}", base_path.display()))?;

    let output = Command::new("fdtoverlay")
        .arg("-i")
        .arg(&base_path)
        .arg("-o")
        .arg(&output_path)
        .args(overlay_paths)
        .output()
        .map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                anyhow!(
                    "`fdtoverlay` not found in PATH; install device-tree-compiler to apply `dtb_overlays`"
                )
            } else {
                anyhow::Error::new(err).context("failed to execute `fdtoverlay`")
            }
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        anyhow::bail!(
            "`fdtoverlay` failed with status {}\nstdout: {}\nstderr: {}",
            output.status,
            stdout.trim(),
            stderr.trim()
        );
    }

    let merged = std::fs::read(&output_path)
        .with_context(|| format!("failed to read overlaid DTB {}", output_path.display()))?;
    validate_dtb_bytes(&merged, "overlaid DTB")?;
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::Command;

    use fdt_edit::Fdt;

    use super::{
        apply_dtb_overlays, ensure_http_boot_dtb_size, normalize_dtb_overlays,
        overlaid_dtb_output_path, validate_dtb_bytes,
    };

    fn compile_dts(dir: &std::path::Path, name: &str, source: &str) -> Option<PathBuf> {
        let dts_path = dir.join(format!("{name}.dts"));
        let dtb_path = dir.join(format!("{name}.dtb"));
        std::fs::write(&dts_path, source).unwrap();
        let status = Command::new("dtc")
            .args(["-@", "-I", "dts", "-O", "dtb", "-o"])
            .arg(&dtb_path)
            .arg(&dts_path)
            .output()
            .ok()?;
        assert!(
            status.status.success(),
            "dtc failed: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        Some(dtb_path)
    }

    #[test]
    fn normalize_dtb_overlays_trims_and_rejects_blank_entries() {
        let mut overlays = vec![" a.dtbo ".into(), "b.dtbo".into()];
        normalize_dtb_overlays(&mut overlays, "test config").unwrap();
        assert_eq!(overlays, vec!["a.dtbo", "b.dtbo"]);

        let mut invalid = vec!["   ".into()];
        let err = normalize_dtb_overlays(&mut invalid, "test config").unwrap_err();
        assert!(err.to_string().contains("dtb_overlays"), "{err}");
    }

    #[test]
    fn validate_dtb_bytes_accepts_fdt_and_rejects_invalid_payloads() {
        let valid = Fdt::new().encode();
        validate_dtb_bytes(valid.as_ref(), "valid DTB").unwrap();

        assert!(validate_dtb_bytes(&[], "empty DTB").is_err());
        assert!(validate_dtb_bytes(b"not a dtb", "short DTB").is_err());

        let mut bad_size = valid.as_ref().to_vec();
        let oversized = (bad_size.len() as u32 + 16).to_be_bytes();
        bad_size[4..8].copy_from_slice(&oversized);
        assert!(validate_dtb_bytes(&bad_size, "bad size DTB").is_err());
    }

    #[test]
    fn ensure_http_boot_dtb_size_enforces_protocol_limit() {
        let limit = httpboot_protocol::MAX_HTTP_BOOT_DTB_BYTES;
        assert!(ensure_http_boot_dtb_size(&vec![0_u8; limit], "limit DTB").is_ok());
        assert!(ensure_http_boot_dtb_size(&vec![0_u8; limit + 1], "oversize DTB").is_err());
    }

    #[test]
    fn overlaid_dtb_output_path_uses_basename_only() {
        let path = overlaid_dtb_output_path(
            std::path::Path::new("/tmp/out"),
            "nested/board.dtb",
            "ostool-s1-",
        );
        assert_eq!(path, PathBuf::from("/tmp/out/ostool-s1-board.dtb"));
    }

    #[test]
    fn apply_dtb_overlays_returns_base_when_empty_and_rejects_missing_overlay() {
        let valid = Fdt::new().encode();
        assert_eq!(
            apply_dtb_overlays(valid.as_ref(), &[]).unwrap(),
            valid.as_ref()
        );

        let err = apply_dtb_overlays(valid.as_ref(), &[PathBuf::from("/nonexistent/a.dtbo")])
            .unwrap_err();
        assert!(err.to_string().contains("does not exist"), "{err}");
    }

    #[test]
    fn apply_dtb_overlays_merges_in_order_with_fdtoverlay() {
        let temp = tempfile::tempdir().unwrap();
        let Some(base_path) = compile_dts(
            temp.path(),
            "base",
            "/dts-v1/;\n/ {\n    chosen {\n        value = \"base\";\n    };\n};\n",
        ) else {
            return;
        };
        if Command::new("fdtoverlay")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let ov1 = compile_dts(
            temp.path(),
            "ov1",
            "/dts-v1/;\n/plugin/;\n&{/chosen} {\n    value = \"first\";\n    first-only = \"one\";\n};\n",
        )
        .unwrap();
        let ov2 = compile_dts(
            temp.path(),
            "ov2",
            "/dts-v1/;\n/plugin/;\n&{/chosen} {\n    value = \"second\";\n};\n",
        )
        .unwrap();

        let base_bytes = std::fs::read(&base_path).unwrap();
        let merged = apply_dtb_overlays(&base_bytes, &[ov1, ov2]).unwrap();
        let fdt = Fdt::from_bytes(&merged).unwrap();
        let chosen = fdt.get_by_path("/chosen").unwrap().as_node();
        assert_eq!(chosen.get_property("value").unwrap().data, b"second\0");
        assert_eq!(chosen.get_property("first-only").unwrap().data, b"one\0");
    }
}
