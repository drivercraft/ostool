//! Offline, one-way board import. This tool is not part of the server runtime.
use anyhow::{Context, ensure};
use clap::Parser;
use ostool_server::{
    BoardConfig, BootConfig, DatabaseConfig, environment,
    persistence::{Database, dtbs::normalize_dtb_name},
};
use ostool_service::persistence::{Database as Inventory, import::Input};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(
    version,
    about = "Import existing board TOML files and DTBs into SQLite or PostgreSQL"
)]
struct Args {
    #[arg(long)]
    env_file: Option<PathBuf>,
    /// Target SQLite inventory, e.g. <Local state directory>/ostool.sqlite3.
    #[arg(long, conflicts_with = "env_file")]
    sqlite: Option<PathBuf>,
    /// Directory containing the existing <board-id>.toml files.
    #[arg(long)]
    board_dir: PathBuf,
    /// Existing DTB directory, required when a source board references a DTB.
    #[arg(long)]
    dtb_dir: Option<PathBuf>,
    /// Validate source and database conflicts without writing business records.
    #[arg(long)]
    dry_run: bool,
}
async fn read_input(args: &Args) -> anyhow::Result<Input> {
    let mut directory = tokio::fs::read_dir(&args.board_dir)
        .await
        .with_context(|| format!("cannot read board directory {}", args.board_dir.display()))?;
    let mut paths = Vec::new();
    while let Some(entry) = directory.next_entry().await? {
        if entry.file_type().await?.is_file()
            && entry.path().extension().is_some_and(|ext| ext == "toml")
        {
            paths.push(entry.path());
        }
    }
    paths.sort();
    let mut boards = BTreeMap::new();
    let mut macs = BTreeSet::new();
    let mut names = BTreeSet::new();
    for path in paths {
        let bytes = read_bounded(&path, 2 * 1024 * 1024).await?;
        let board: BoardConfig =
            toml::from_str(std::str::from_utf8(&bytes).context("board TOML must be UTF-8")?)
                .with_context(|| format!("invalid board file {}", path.display()))?;
        board
            .validate()
            .with_context(|| format!("invalid board {}", path.display()))?;
        ensure!(
            path.file_stem().and_then(|s| s.to_str()) == Some(board.id.as_str()),
            "board ID {} does not match filename {}",
            board.id,
            path.display()
        );
        if let Some(identity) = &board.network_identity {
            ensure!(
                macs.insert(identity.mac_address),
                "duplicate source MAC {}",
                identity.mac_address
            );
        }
        if let BootConfig::Uboot(profile) = &board.boot
            && let Some(name) = &profile.dtb_name
        {
            names.insert(normalize_dtb_name(name)?);
        }
        let id = board.id.clone();
        ensure!(
            boards.insert(id.clone(), board).is_none(),
            "duplicate board ID {id}"
        );
    }
    // Local inventory can contain uploaded DTBs that no board currently uses.
    if args.sqlite.is_some()
        && let Some(root) = &args.dtb_dir
    {
        let mut dir = tokio::fs::read_dir(root).await?;
        while let Some(entry) = dir.next_entry().await? {
            if entry.file_type().await?.is_file()
                && entry.path().extension().is_some_and(|ext| ext == "dtb")
            {
                names.insert(normalize_dtb_name(
                    entry.file_name().to_str().context("invalid DTB filename")?,
                )?);
            }
        }
    }
    ensure!(
        !boards.is_empty() || !names.is_empty(),
        "no board TOML files or DTBs found in the source directories"
    );
    let mut dtbs = BTreeMap::new();
    for name in names {
        let root = args
            .dtb_dir
            .as_ref()
            .context("source boards reference DTBs; specify --dtb-dir")?;
        let content = read_bounded(&root.join(&name), 10 * 1024 * 1024).await?;
        ensure!(!content.is_empty(), "referenced DTB {name} is empty");
        dtbs.insert(name, content);
    }
    Ok(Input { boards, dtbs })
}
async fn read_bounded(path: &Path, limit: u64) -> anyhow::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(path)
        .await
        .with_context(|| format!("cannot read {}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).await?;
    ensure!(
        bytes.len() as u64 <= limit,
        "file exceeds size limit: {}",
        path.display()
    );
    Ok(bytes)
}
// Local has only the shared migrations. A Lab database additionally has
// account tables, whose migration checksums must be verified by Lab.
async fn sqlite_inventory(
    options: sqlx::sqlite::SqliteConnectOptions,
    dry_run: bool,
    config: &DatabaseConfig,
) -> anyhow::Result<(Inventory, bool)> {
    if options.get_filename().try_exists()? {
        let pool = sqlx::SqlitePool::connect_with(options.clone().read_only(true)).await?;
        if dry_run {
            return Ok((Inventory::Sqlite(pool), false));
        }
        let lab: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type='table' AND name='users')",
        )
        .fetch_one(&pool)
        .await?;
        pool.close().await;
        if lab {
            return Ok((Database::sqlite(options, config).await?.into(), true));
        }
    } else if dry_run {
        return Ok((Inventory::sqlite(Path::new(":memory:")).await?, false));
    }
    Ok((
        Inventory::open_sqlite(
            options,
            1,
            config
                .migrate
                .then_some(&ostool_service::persistence::sqlite_migrations()),
        )
        .await?,
        false,
    ))
}

async fn run(args: Args) -> anyhow::Result<()> {
    // Complete source validation precedes database schema/business writes.
    let input = read_input(&args).await?;
    let mut database_config = DatabaseConfig::default();
    let sqlite = if let Some(path) = &args.sqlite {
        Some(sqlx::sqlite::SqliteConnectOptions::new().filename(path))
    } else {
        environment::apply_database(&mut database_config, args.env_file.as_deref())?;
        database_config
            .url
            .as_deref()
            .filter(|url| url.starts_with("sqlite:"))
            .map(str::parse)
            .transpose()?
    };
    let _lock;
    let (inventory, lab) = if let Some(options) = sqlite {
        ensure!(
            database_config.schema.is_none(),
            "PostgreSQL schema cannot be used with SQLite"
        );
        let path = options.get_filename();
        ensure!(
            path != Path::new(":memory:")
                && !path.to_string_lossy().starts_with("file:sqlx-in-memory-"),
            "offline import requires a persistent SQLite file"
        );
        let root = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        _lock = std::fs::File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join("service.lock"))?;
        _lock
            .try_lock()
            .context("stop the Local service before importing inventory")?;
        sqlite_inventory(options, args.dry_run, &database_config).await?
    } else {
        if args.dry_run {
            database_config.migrate = false;
        }
        let database = Database::connect(&database_config).await?;
        if args.dry_run
            && let Inventory::Postgres(pool) = &*database
        {
            let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
                .fetch_one(pool)
                .await?;
            ensure!(
                database_config
                    .schema
                    .as_ref()
                    .is_none_or(|schema| schema == &current_schema),
                "dry-run requires the target schema to be initialized by the new server"
            );
            let tables:i64=sqlx::query_scalar("SELECT count(*) FROM pg_tables WHERE schemaname=current_schema() AND tablename IN ('board_records','dtb_records')").fetch_one(pool).await?;
            ensure!(
                tables == 2,
                "dry-run requires the target schema to be initialized by the new server"
            );
        }
        (database.into(), true)
    };
    let mut tx = if args.dry_run {
        inventory.read_snapshot().await?
    } else {
        inventory.begin().await?
    };
    let counts = tx.import(&input, args.dry_run).await?;
    if args.dry_run {
        tx.rollback().await?;
    } else {
        if lab && counts.boards + counts.dtbs > 0 {
            Database::audit_import(&mut tx, &counts).await?;
        }
        tx.commit().await?;
    }
    let skipped_boards = counts.skipped_boards;
    let skipped_dtbs = counts.skipped_dtbs;
    if args.dry_run {
        println!(
            "Validated: {} boards, {} DTBs. Would import: {} boards, {} DTBs. Identical records skipped: {} boards, {} DTBs. No records written.",
            input.boards.len(),
            input.dtbs.len(),
            counts.boards,
            counts.dtbs,
            skipped_boards,
            skipped_dtbs
        );
    } else {
        println!(
            "Imported: {} boards, {} DTBs. Identical records skipped: {} boards, {} DTBs. Source files unchanged. Restart the service to load the imported inventory.",
            counts.boards, counts.dtbs, skipped_boards, skipped_dtbs
        );
    }
    Ok(())
}
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    run(Args::parse()).await
}
