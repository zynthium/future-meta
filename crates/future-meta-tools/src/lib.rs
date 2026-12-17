pub mod archive_update;
#[cfg(feature = "sqlite-tools")]
pub mod compact;
#[cfg(feature = "sqlite-tools")]
mod compact_storage;
#[cfg(feature = "sqlite-tools")]
pub mod coverage;
#[cfg(feature = "sqlite-tools")]
pub mod db;
#[cfg(feature = "sqlite-tools")]
pub mod export;
#[cfg(feature = "sqlite-tools")]
pub mod hash;
pub mod model;
#[cfg(feature = "sqlite-tools")]
pub mod rebuild;
#[cfg(feature = "sqlite-tools")]
pub mod update_collected;

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(name = "future-meta-tools")]
#[command(about = "Maintain and export future-meta fee history")]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
#[cfg_attr(not(feature = "sqlite-tools"), allow(clippy::enum_variant_names))]
enum Command {
    /// Decode a client archive for local collection and migration tooling.
    InspectArchive {
        #[arg(long)]
        archive: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Append a complete, normalized official interval to a client archive.
    UpdateArchive {
        #[arg(long)]
        archive: PathBuf,
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Add reviewed, previously absent contract histories to an approved archive.
    ExtendArchive {
        #[arg(long)]
        archive: PathBuf,
        #[arg(long)]
        supplement: PathBuf,
        #[arg(long)]
        baseline_sha256: String,
        #[arg(long)]
        checked_through: String,
        #[arg(long)]
        out: PathBuf,
    },
    /// Prepend reviewed, earlier historical records before an approved archive's `history_start`.
    PrependArchive {
        #[arg(long)]
        archive: PathBuf,
        #[arg(long)]
        supplement: PathBuf,
        #[arg(long)]
        baseline_sha256: String,
        #[arg(long)]
        checked_through: String,
        #[arg(long)]
        out: PathBuf,
    },
    #[cfg(feature = "sqlite-tools")]
    UpdateCollected {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        delta: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    #[cfg(feature = "sqlite-tools")]
    CompactSeed {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    #[cfg(feature = "sqlite-tools")]
    VerifyCollected {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    #[cfg(feature = "sqlite-tools")]
    RebuildCollected {
        #[arg(long, default_value = "data")]
        metadata_dir: PathBuf,
        #[arg(long)]
        settle_dir: PathBuf,
        #[arg(long)]
        settlement_sources: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    #[cfg(feature = "sqlite-tools")]
    Export {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    #[cfg(feature = "sqlite-tools")]
    Inspect {
        #[arg(long)]
        db: PathBuf,
    },
    /// Audit coverage completeness of local history evidence.
    #[cfg(feature = "sqlite-tools")]
    AuditCoverage {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        from: String,
        #[arg(long)]
        through: String,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        strict: bool,
    },
}

/// Parse CLI arguments and dispatch the selected daemon command.
///
/// # Errors
///
/// Returns an error if the selected command fails.
pub fn run() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::InspectArchive { archive, out } => {
            let decoded = future_meta::FeeArchive::decode(&std::fs::read(archive)?)?;
            future_meta::FutureMeta::from_archive(decoded.clone())?;
            std::fs::write(out, serde_json::to_vec(&decoded)?)?;
            Ok(())
        }
        Command::UpdateArchive {
            archive,
            input,
            out,
        } => print_json(&archive_update::update(&archive, &input, &out)?),
        Command::ExtendArchive {
            archive,
            supplement,
            baseline_sha256,
            checked_through,
            out,
        } => print_json(&archive_update::extend(
            &archive,
            &supplement,
            &baseline_sha256,
            &checked_through,
            &out,
        )?),
        Command::PrependArchive {
            archive,
            supplement,
            baseline_sha256,
            checked_through,
            out,
        } => print_json(&archive_update::prepend(
            &archive,
            &supplement,
            &baseline_sha256,
            &checked_through,
            &out,
        )?),
        #[cfg(feature = "sqlite-tools")]
        Command::UpdateCollected { db, delta, out } => {
            print_json(&update_collected::update_collected(&db, &delta, &out)?)
        }
        #[cfg(feature = "sqlite-tools")]
        Command::CompactSeed { db, out } => print_json(&compact::compact_seed(&db, &out)?),
        #[cfg(feature = "sqlite-tools")]
        Command::VerifyCollected { db, out } => {
            let report = rebuild::verify(&db)?;
            std::fs::write(out, serde_json::to_vec_pretty(&report)?)?;
            print_json(&report)
        }
        #[cfg(feature = "sqlite-tools")]
        Command::RebuildCollected {
            metadata_dir,
            settle_dir,
            settlement_sources,
            out,
        } => print_json(&rebuild::rebuild(&rebuild::RebuildOptions {
            metadata_dir,
            settle_dir,
            settlement_sources,
            out,
        })?),
        #[cfg(feature = "sqlite-tools")]
        Command::Export { db, out } => export::export_archive(&db, &out),
        #[cfg(feature = "sqlite-tools")]
        Command::Inspect { db } => db::inspect(&db),
        #[cfg(feature = "sqlite-tools")]
        Command::AuditCoverage {
            db,
            from,
            through,
            out,
            strict,
        } => {
            let boundary = coverage::CoverageBoundary::parse(&from, &through)?;
            let report = coverage::audit_history_coverage_to_path(&db, boundary, &out, strict)?;
            eprintln!(
                "coverage audit: contracts={} complete={} findings={} out={}",
                report.contracts,
                report.complete_contracts,
                report.findings.len(),
                out.display()
            );
            Ok(())
        }
    }
}

fn print_json<T: serde::Serialize>(value: &T) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Cli, Command};
    use clap::Parser;
    #[cfg(feature = "sqlite-tools")]
    use std::path::PathBuf;

    #[test]
    fn retired_automatic_update_and_legacy_importer_commands_are_rejected() {
        for command in [
            "discover",
            "seed-history",
            "import-v11-baseline",
            "update-latest",
            "diagnose-latest",
            "backfill-jin10",
            "validate-jin10",
            "refresh",
            "migrate-schema5",
            "verify-schema5-equivalence",
            "scan-announcements",
            "stage-official",
            "retain-official-snapshot",
            "apply-verified-official",
            "import-official-history",
            "import-official-metadata",
            "import-cffex-metadata",
            "import-czce-metadata",
            "import-czce-parameters",
            "import-dce-parameters",
            "import-dce-calendar",
            "import-gfex-parameters",
            "import-gfex-calendar",
            "import-ine-parameters",
            "import-shfe-parameters",
            "import-contract-base-info",
            "import-product-specs",
            "repair-review-history",
            "migrate-contract-specs",
        ] {
            let error = Cli::try_parse_from(["future-meta-tools", command]).unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::InvalidSubcommand);
        }
    }

    #[test]
    fn core_archive_commands_parse_cleanly() {
        let inspect = Cli::try_parse_from([
            "future-meta-tools",
            "inspect-archive",
            "--archive",
            "/tmp/latest.fmeta.zst",
            "--out",
            "/tmp/archive.json",
        ])
        .unwrap();
        assert!(matches!(inspect.command, Command::InspectArchive { .. }));

        let update = Cli::try_parse_from([
            "future-meta-tools",
            "update-archive",
            "--archive",
            "/tmp/latest.fmeta.zst",
            "--input",
            "/tmp/batch.json",
            "--out",
            "/tmp/out",
        ])
        .unwrap();
        assert!(matches!(update.command, Command::UpdateArchive { .. }));

        let extend = Cli::try_parse_from([
            "future-meta-tools",
            "extend-archive",
            "--archive",
            "/tmp/latest.fmeta.zst",
            "--supplement",
            "/tmp/supplement.fmeta.zst",
            "--baseline-sha256",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "--checked-through",
            "2026-12-10",
            "--out",
            "/tmp/extended",
        ])
        .unwrap();
        assert!(matches!(extend.command, Command::ExtendArchive { .. }));

        let prepend = Cli::try_parse_from([
            "future-meta-tools",
            "prepend-archive",
            "--archive",
            "/tmp/latest.fmeta.zst",
            "--supplement",
            "/tmp/prepend.fmeta.zst",
            "--baseline-sha256",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "--checked-through",
            "2026-12-10",
            "--out",
            "/tmp/prepended",
        ])
        .unwrap();
        assert!(matches!(prepend.command, Command::PrependArchive { .. }));
    }

    #[cfg(not(feature = "sqlite-tools"))]
    #[test]
    fn sqlite_tool_commands_require_sqlite_tools_feature() {
        for command in [
            "update-collected",
            "compact-seed",
            "verify-collected",
            "rebuild-collected",
            "export",
            "inspect",
            "audit-coverage",
        ] {
            let error = Cli::try_parse_from(["future-meta-tools", command]).unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::InvalidSubcommand);
        }
    }

    #[cfg(feature = "sqlite-tools")]
    #[test]
    fn official_increment_cli_keeps_seed_delta_and_new_output_separate() {
        let cli = Cli::try_parse_from([
            "future-meta-tools",
            "update-collected",
            "--db",
            "/tmp/seed.sqlite",
            "--delta",
            "/tmp/delta.sqlite",
            "--out",
            "/tmp/updated.sqlite",
        ])
        .unwrap();
        match cli.command {
            Command::UpdateCollected { db, delta, out } => {
                assert_eq!(db, PathBuf::from("/tmp/seed.sqlite"));
                assert_eq!(delta, PathBuf::from("/tmp/delta.sqlite"));
                assert_eq!(out, PathBuf::from("/tmp/updated.sqlite"));
            }
            _ => panic!("expected update-collected command"),
        }
    }

    #[cfg(feature = "sqlite-tools")]
    #[test]
    fn coverage_cli_requires_boundary_output_and_strict_flag() {
        let cli = Cli::try_parse_from([
            "future-meta-tools",
            "audit-coverage",
            "--db",
            "data/future-meta.sqlite",
            "--from",
            "2020-01-01",
            "--through",
            "2026-08-24",
            "--out",
            "coverage.json",
            "--strict",
        ])
        .unwrap();

        match cli.command {
            Command::AuditCoverage {
                db,
                from,
                through,
                out,
                strict,
            } => {
                assert_eq!(db, PathBuf::from("data/future-meta.sqlite"));
                assert_eq!(from, "2020-01-01");
                assert_eq!(through, "2026-08-24");
                assert_eq!(out, PathBuf::from("coverage.json"));
                assert!(strict);
            }
            _ => panic!("expected audit-coverage command"),
        }
    }

    #[cfg(feature = "sqlite-tools")]
    #[test]
    fn sqlite_maintenance_clis_parse_expected_flags() {
        let rebuild = Cli::try_parse_from([
            "future-meta-tools",
            "rebuild-collected",
            "--metadata-dir",
            "/tmp/meta",
            "--settle-dir",
            "/tmp/settle",
            "--settlement-sources",
            "/tmp/sources.json",
            "--out",
            "/tmp/rebuilt.sqlite",
        ])
        .unwrap();
        assert!(matches!(rebuild.command, Command::RebuildCollected { .. }));

        let export = Cli::try_parse_from([
            "future-meta-tools",
            "export",
            "--db",
            "/tmp/rebuilt.sqlite",
            "--out",
            "/tmp/public",
        ])
        .unwrap();
        assert!(matches!(export.command, Command::Export { .. }));

        let inspect = Cli::try_parse_from([
            "future-meta-tools",
            "inspect",
            "--db",
            "/tmp/rebuilt.sqlite",
        ])
        .unwrap();
        assert!(matches!(inspect.command, Command::Inspect { .. }));
    }
}
