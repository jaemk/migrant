//! Interactive and terminal-facing commands: `init`, `list`, `edit`, `shell`.

use std::env;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use migrant_lib::{Config, DbKind, Direction, FileMigration, Report, Settings};

use crate::status::StatusRow;
use crate::Result;

const CONFIG_FILE: &str = "Migrant.toml";

/// Print `msg` and read a trimmed line from stdin
fn prompt(msg: &str) -> Result<String> {
    print!("{}", msg);
    io::stdout().flush()?;
    let mut s = String::new();
    io::stdin().read_line(&mut s)?;
    Ok(s.trim().to_string())
}

/// Open `path` with `$EDITOR` (default `vim`) and wait for it to exit
fn open_in_editor(path: &Path) -> Result<()> {
    let editor = env::var("EDITOR").unwrap_or_else(|_| "vim".to_string());
    println!("* Running: `{} {}`", editor, path.display());
    prompt(" -- Press [ENTER] to open now or [CTRL+C] to exit and edit manually")?;
    let status = Command::new(&editor)
        .arg(path)
        .spawn()
        .map_err(|e| format!("Error running editor `{}`: {}", editor, e))?
        .wait()?;
    if !status.success() {
        return Err(format!("Editor `{}` exited with {}", editor, status).into());
    }
    Ok(())
}

/// The full tags of the migrations called `name`, i.e. `<timestamp>_<name>`,
/// or only `name` itself when it is a migration's full tag
pub fn tags_named(config: &Config, name: &str) -> Result<Vec<String>> {
    let migrations = migrant_lib::discover_migrations(config.migration_location()?)?;
    let tags: Vec<&str> = migrations.iter().map(FileMigration::tag).collect();
    if tags.contains(&name) {
        return Ok(vec![name.to_owned()]);
    }
    Ok(tags
        .into_iter()
        .filter(|tag| tag.split_once('_').is_some_and(|(_, n)| n == name))
        .map(str::to_owned)
        .collect())
}

/// Resolve an `apply --to` argument to a migration tag: a full tag, or the
/// name after a timestamp when exactly one migration has that name. Anything
/// else is passed through for the migrator to reject.
pub fn resolve_tag(config: &Config, arg: &str) -> Result<String> {
    let named = tags_named(config, arg)?;
    match named.as_slice() {
        [tag] => Ok(tag.clone()),
        [] => Ok(arg.to_owned()),
        _ => Err(format!(
            "`{}` names more than one migration: {}",
            arg,
            named.join(", ")
        )
        .into()),
    }
}

/// Warn when the migrations directory doesn't exist, since a misconfigured
/// `migration_location` otherwise looks like a project with no migrations
pub fn warn_missing_migrations_dir(config: &Config) -> Result<()> {
    let location = config.migration_location()?;
    if !location.try_exists()? {
        log::warn!("migrations directory {} does not exist", location.display());
    }
    Ok(())
}

/// Print an `apply --dry-run` plan
pub fn print_plan(plan: &Report) {
    let verb = match plan.direction() {
        Direction::Up => "apply",
        _ => "revert",
    };
    if plan.is_empty() {
        println!("Nothing to {}", verb);
    }
    for entry in plan.entries() {
        let note = if entry.repeatable() {
            " (repeatable)"
        } else {
            ""
        };
        println!("Would {}: {}{}", verb, entry.tag(), note);
    }
}

/// Write a `Migrant.toml` template to `dir`.
///
/// When `interactive`, the location is confirmed, the database type is
/// prompted for if `db_type` is `None`, and the written file is opened for
/// editing before `setup` runs.
pub fn init(
    dir: &Path,
    db_type: Option<&str>,
    env_defaults: bool,
    interactive: bool,
) -> Result<()> {
    let db_kind = db_type.map(str::parse::<DbKind>).transpose()?;
    let dir = if interactive {
        confirm_config_dir(dir)?
    } else {
        dir.to_owned()
    };
    let db_kind = match db_kind {
        Some(kind) => kind,
        None if interactive => prompt_for_database_type()?,
        None => return Err("A database type must be specified with `--type`".into()),
    };

    // Prompted types get an explicit `migrations` location; `--type` keeps the
    // template's defaults.
    let migrations = if db_type.is_none() {
        Some("migrations")
    } else {
        None
    };
    let initializer = Config::init_in(&dir).with_env_defaults(env_defaults);
    let initializer = match db_kind {
        DbKind::Sqlite => {
            let mut options = Settings::configure_sqlite();
            if let Some(loc) = migrations {
                options = options.migration_location(loc);
            }
            initializer.with_sqlite_options(options)
        }
        DbKind::Postgres => {
            let mut options = Settings::configure_postgres();
            if let Some(loc) = migrations {
                options = options.migration_location(loc);
            }
            initializer.with_postgres_options(options)
        }
        DbKind::MySql => {
            let mut options = Settings::configure_mysql();
            if let Some(loc) = migrations {
                options = options.migration_location(loc);
            }
            initializer.with_mysql_options(options)
        }
        other => return Err(format!("unsupported database type: {}", other).into()),
    };

    println!(
        "\n ** Writing {} config template to {:?}",
        db_kind,
        initializer.path()
    );
    let path = initializer.initialize()?;
    println!(
        "\n ** Please update `{}` with your database credentials and run `setup`\n",
        CONFIG_FILE
    );

    if interactive {
        println!(" -- After editing, the `setup` command will be run for you");
        open_in_editor(&path)?;
        println!();
        setup(&Config::from_settings_file(&path)?, false)?;
    }
    Ok(())
}

/// Connect to the database and create or upgrade the migrations table, which
/// the library logs
pub fn setup(config: &Config, quiet: bool) -> Result<()> {
    config.setup()?;
    if !quiet {
        println!(
            "Setup complete. Applied migrations are recorded in `{}`",
            config.migrations_table()
        );
    }
    Ok(())
}

/// Confirm the settings file location, returning the directory to write it to
fn confirm_config_dir(dir: &Path) -> Result<PathBuf> {
    println!(
        " A new `{}` config file will be created at the following location: ",
        CONFIG_FILE
    );
    println!("   {:?}", dir.join(CONFIG_FILE).display());
    let ans = prompt(" Is this ok? [Y/n] ")?;
    if ans.is_empty() || ans.eq_ignore_ascii_case("y") {
        return Ok(dir.to_owned());
    }

    println!(" You can specify the absolute location now, or nothing to exit");
    let ans = prompt(" >> ")?;
    if ans.is_empty() {
        return Err(format!("No `{}` path provided", CONFIG_FILE).into());
    }
    let path = PathBuf::from(ans);
    match path.parent() {
        Some(parent) if path.is_absolute() && path.file_name() == Some(CONFIG_FILE.as_ref()) => {
            Ok(parent.to_owned())
        }
        _ => Err(format!(
            "Invalid absolute path: {}, must end in `{}`",
            path.display(),
            CONFIG_FILE
        )
        .into()),
    }
}

fn prompt_for_database_type() -> Result<DbKind> {
    println!("\n ** Gathering database information...");
    let db_kind = prompt(" database type (sqlite|postgres|mysql) >> ")?;
    db_kind
        .parse::<DbKind>()
        .map_err(|_| format!("unsupported database type: {}", db_kind).into())
}

/// Print the applied and available migrations
pub fn list(config: &Config) -> Result<()> {
    let statuses = config.migration_statuses()?;
    if statuses.is_empty() {
        if config.is_explicit() {
            println!("No migrations specified");
        } else {
            println!(
                "No migrations found under {:?}",
                config.migration_location()?
            );
        }
        return Ok(());
    }
    println!("Current Migration Status:");
    for mig in &statuses {
        println!(" -> {}", StatusRow::from(mig).render_text());
    }
    Ok(())
}

/// Open the up or down file of the migration whose tag contains `tag`,
/// prompting for a selection when several match.
pub fn edit(config: &Config, tag: &str, direction: Direction) -> Result<()> {
    let mig_dir = config.migration_location()?;
    let available = migrant_lib::discover_migrations(&mig_dir)?;
    if available.is_empty() {
        println!("No migrations found under {:?}", mig_dir);
        return Ok(());
    }

    let matches = available
        .into_iter()
        .filter(|m| m.tag().contains(tag))
        .collect::<Vec<_>>();
    let mig = match matches.len() {
        0 => return Err(format!("No migrations found with tag: {}", tag).into()),
        1 => &matches[0],
        _ => {
            println!("* Multiple tags found!");
            select_from_matches(tag, &matches)?
        }
    };
    let file = match direction {
        Direction::Up => mig.up_path(),
        Direction::Down => mig.down_path(),
    };
    let file =
        file.ok_or_else(|| format!("`{}` has no {} migration file", mig.tag(), direction))?;
    open_in_editor(file)
}

fn select_from_matches<'a>(tag: &str, matches: &'a [FileMigration]) -> Result<&'a FileMigration> {
    let max = matches.len();
    loop {
        println!("* Migrations matching `{}`:", tag);
        for (row, mig) in matches.iter().enumerate() {
            println!("    {}) {}", row + 1, mig.tag());
        }
        let ans = prompt(&format!("\n Please select a migration [1-{}] >> ", max))?;
        match ans.parse::<usize>() {
            Ok(n) if (1..=max).contains(&n) => return Ok(&matches[n - 1]),
            Ok(_) => println!("\nPlease select a number between 1-{}", max),
            Err(e) => println!("\nError: {}", e),
        }
    }
}

/// Open the database's own shell utility.
///
/// | database    | program                                                    |
/// |-------------|------------------------------------------------------------|
/// | `postgres`  | `psql`                                                     |
/// | `sqlite`    | `sqlite3`                                                  |
/// | `mysql`     | `mysqlsh` (`mysql-shell`) if installed, otherwise `mysql`  |
pub fn shell(config: &Config) -> Result<()> {
    let spec = build_shell_command(config, program_on_path("mysqlsh"))?;
    let mut command = Command::new(&spec.program);
    command.args(&spec.args);
    for (key, value) in &spec.envs {
        command.env(key, value);
    }
    command
        .spawn()
        .map_err(|e| {
            format!(
                "Error running command `{}`. Is it available on your PATH? -> {}",
                spec.program, e
            )
        })?
        .wait()?;
    Ok(())
}

/// A database shell invocation: the program, its arguments, and extra
/// environment variables.
///
/// The password is carried in `envs`, never in `args`, so it does not appear
/// in the process' `argv` (`/proc/<pid>/cmdline`), which other local users
/// can read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ShellCommandSpec {
    program: String,
    args: Vec<String>,
    envs: Vec<(String, String)>,
}

/// Check whether an executable with the given name exists on `$PATH`.
fn program_on_path(name: &str) -> bool {
    let Some(path) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

fn decode(s: &str) -> Result<String> {
    Ok(percent_encoding::percent_decode_str(s)
        .decode_utf8()?
        .into_owned())
}

/// Whether a connection parameter is the ssl mode, in the spellings
/// `migrant_lib` accepts
fn is_ssl_mode(key: &str) -> bool {
    key.replace(['-', '_'], "").eq_ignore_ascii_case("sslmode")
}

/// Build the shell invocation for `config` without spawning anything.
///
/// `mysqlsh_available` selects the mysql client: MySQL Shell (`mysqlsh`) when
/// installed, otherwise the classic `mysql` client.
fn build_shell_command(config: &Config, mysqlsh_available: bool) -> Result<ShellCommandSpec> {
    if config.database_type() == DbKind::Sqlite {
        let path = config.database_path()?;
        if path == Path::new(":memory:") {
            return Err("shell is not supported for in-memory sqlite databases".into());
        }
        let path = path
            .to_str()
            .ok_or_else(|| format!("PathError: Invalid utf8: {:?}", path))?;
        return Ok(ShellCommandSpec {
            program: "sqlite3".to_string(),
            args: vec![path.to_string()],
            envs: vec![],
        });
    }

    let mut url = url::Url::parse(&config.connect_string()?)?;
    let password = decode(url.password().unwrap_or_default())?;
    url.set_password(None)
        .map_err(|_| "Unable to strip password from database connection string")?;
    // Without a password, the client keeps its own ways to find one, e.g.
    // `PGPASSWORD` or `.pgpass`.
    let password_env = |name: &str| match password.as_str() {
        "" => vec![],
        password => vec![(name.to_string(), password.to_string())],
    };
    let ssl_mode = url
        .query_pairs()
        .find(|(key, _)| is_ssl_mode(key))
        .map(|(_, value)| value.into_owned());
    let ssl_cert_file = config
        .ssl_cert_file()
        .map(|path| path.to_string_lossy().into_owned());
    // The mysql clients' TLS options. Each defaults to a root certificate
    // without a mode not being checked, where migrant verifies with it.
    let mut mysql_tls_args = vec![];
    if let Some(mode) = ssl_mode
        .clone()
        .or(ssl_cert_file.as_ref().map(|_| "VERIFY_IDENTITY".into()))
    {
        mysql_tls_args.push(format!("--ssl-mode={}", mode.to_ascii_uppercase()));
    }
    if let Some(ref path) = ssl_cert_file {
        mysql_tls_args.push(format!("--ssl-ca={}", path));
    }
    match config.database_type() {
        // psql reads the password from `PGPASSWORD`.
        DbKind::Postgres => {
            let mut envs = password_env("PGPASSWORD");
            if let Some(path) = ssl_cert_file {
                envs.push(("PGSSLROOTCERT".to_string(), path));
                if ssl_mode.is_none() {
                    envs.push(("PGSSLMODE".to_string(), "verify-full".to_string()));
                }
            }
            Ok(ShellCommandSpec {
                program: "psql".to_string(),
                args: vec![url.to_string()],
                envs,
            })
        }
        // Both mysql clients read `MYSQL_PWD` for classic-protocol auth.
        DbKind::MySql if mysqlsh_available => Ok(ShellCommandSpec {
            program: "mysqlsh".to_string(),
            args: ["--sql".to_string(), "--uri".to_string(), url.to_string()]
                .into_iter()
                .chain(mysql_tls_args)
                .collect(),
            envs: password_env("MYSQL_PWD"),
        }),
        // The classic `mysql` client does not accept a URI.
        DbKind::MySql => Ok(ShellCommandSpec {
            program: "mysql".to_string(),
            args: [
                "-h".to_string(),
                decode(url.host_str().unwrap_or("localhost"))?,
                "-P".to_string(),
                url.port().unwrap_or(3306).to_string(),
                "-u".to_string(),
                decode(url.username())?,
                "-D".to_string(),
                decode(url.path().trim_start_matches('/'))?,
            ]
            .into_iter()
            .chain(mysql_tls_args)
            .collect(),
            envs: password_env("MYSQL_PWD"),
        }),
        other => Err(format!("shell is not supported for {}", other).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A password with characters that must be percent-encoded in a URL: `@`
    // becomes `%40` and the space becomes `%20`. If the raw or encoded form
    // ever leaks into `argv`, these tests catch it.
    const RAW_PASSWORD: &str = "p@ss w";
    const ENCODED_PASSWORD: &str = "p%40ss%20w";

    fn postgres_config() -> Config {
        let settings = Settings::configure_postgres()
            .database_name("mydb")
            .database_user("myuser")
            .database_password(RAW_PASSWORD)
            .database_host("localhost")
            .database_port(5432)
            .build()
            .unwrap();
        Config::with_settings(settings)
    }

    fn mysql_config() -> Config {
        let settings = Settings::configure_mysql()
            .database_name("mydb")
            .database_user("myuser")
            .database_password(RAW_PASSWORD)
            .database_host("localhost")
            .database_port(3306)
            .build()
            .unwrap();
        Config::with_settings(settings)
    }

    fn assert_no_password_in_args(args: &[String]) {
        for arg in args {
            assert!(
                !arg.contains(RAW_PASSWORD),
                "raw password leaked into argv: {:?}",
                arg
            );
            assert!(
                !arg.contains(ENCODED_PASSWORD),
                "encoded password leaked into argv: {:?}",
                arg
            );
        }
    }

    fn has_env(spec: &ShellCommandSpec, key: &str) -> bool {
        spec.envs.iter().any(|(k, v)| k == key && v == RAW_PASSWORD)
    }

    #[test]
    fn postgres_shell_keeps_password_out_of_argv() {
        let spec = build_shell_command(&postgres_config(), true).unwrap();
        assert_eq!(spec.program, "psql");
        assert_no_password_in_args(&spec.args);
        assert!(spec.args.iter().any(|a| a.starts_with("postgres://")));
        assert!(has_env(&spec, "PGPASSWORD"), "{:?}", spec.envs);
    }

    #[test]
    fn shell_without_a_password_leaves_the_client_to_find_one() {
        for (url, mysqlsh) in [
            ("postgres://me@localhost/app", false),
            ("mysql://me@localhost/app", false),
            ("mysql://me@localhost/app", true),
        ] {
            let config = Config::with_settings(Settings::from_url(url).unwrap());
            let spec = build_shell_command(&config, mysqlsh).unwrap();
            assert!(spec.envs.is_empty(), "{:?}", spec.envs);
        }
    }

    #[test]
    fn shell_connects_with_the_configured_tls() {
        let dir = tempfile::tempdir().unwrap();
        let ca = dir.path().join("ca.pem");
        let ca_arg = format!("--ssl-ca={}", ca.display());

        let postgres = |params: &[(&str, &str)]| {
            let settings = Settings::configure_postgres()
                .database_url("postgres://me@localhost/app")
                .database_params(params)
                .ssl_cert_file(&ca)
                .build()
                .unwrap();
            build_shell_command(&Config::with_settings(settings), false).unwrap()
        };
        let cert_env = ("PGSSLROOTCERT".to_string(), ca.display().to_string());
        let mode_env = ("PGSSLMODE".to_string(), "verify-full".to_string());
        assert_eq!(postgres(&[]).envs, [cert_env.clone(), mode_env]);
        assert_eq!(postgres(&[("sslmode", "verify-ca")]).envs, [cert_env]);

        let mysql = |mode: &str, with_ca: bool, mysqlsh: bool| {
            let mut settings =
                Settings::configure_mysql().database_url(format!("mysql://me@localhost/app{mode}"));
            if with_ca {
                settings = settings.ssl_cert_file(&ca);
            }
            let config = Config::with_settings(settings.build().unwrap());
            build_shell_command(&config, mysqlsh).unwrap().args
        };
        for mysqlsh in [false, true] {
            let args = mysql("?ssl-mode=required", false, mysqlsh);
            assert_eq!(args.last().unwrap(), "--ssl-mode=REQUIRED");
            let args = mysql("", true, mysqlsh);
            assert!(
                args.ends_with(&["--ssl-mode=VERIFY_IDENTITY".into(), ca_arg.clone()]),
                "{args:?}"
            );
            let args = mysql("", false, mysqlsh);
            assert!(!args.iter().any(|a| a.contains("ssl")), "{args:?}");
        }
    }

    #[test]
    fn mysqlsh_shell_keeps_password_out_of_argv() {
        let spec = build_shell_command(&mysql_config(), true).unwrap();
        assert_eq!(spec.program, "mysqlsh");
        assert_no_password_in_args(&spec.args);
        assert!(spec.args.iter().any(|a| a.starts_with("mysql://")));
        assert!(has_env(&spec, "MYSQL_PWD"), "{:?}", spec.envs);
    }

    #[test]
    fn mysql_classic_shell_fallback_keeps_password_out_of_argv() {
        let spec = build_shell_command(&mysql_config(), false).unwrap();
        assert_eq!(spec.program, "mysql");
        assert_no_password_in_args(&spec.args);
        assert_eq!(
            spec.args,
            vec![
                "-h",
                "localhost",
                "-P",
                "3306",
                "-u",
                "myuser",
                "-D",
                "mydb"
            ]
        );
        assert!(has_env(&spec, "MYSQL_PWD"), "{:?}", spec.envs);
    }

    #[test]
    fn mysql_classic_shell_decodes_url_components() {
        let settings = Settings::configure_mysql()
            .database_name("my db")
            .database_user("my user")
            .database_password(RAW_PASSWORD)
            .database_host("db.local")
            .database_port(3307)
            .build()
            .unwrap();
        let spec = build_shell_command(&Config::with_settings(settings), false).unwrap();
        assert_eq!(
            spec.args,
            vec!["-h", "db.local", "-P", "3307", "-u", "my user", "-D", "my db"]
        );
    }

    #[test]
    fn sqlite_shell_opens_database_path() {
        // A tempdir path is absolute on every platform; `/tmp` is not on Windows.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("some.db");
        let settings = Settings::configure_sqlite()
            .database_path(&db)
            .build()
            .unwrap();
        let spec = build_shell_command(&Config::with_settings(settings), false).unwrap();
        assert_eq!(spec.program, "sqlite3");
        assert_eq!(spec.args, vec![db.to_str().unwrap()]);
        assert!(spec.envs.is_empty());
    }

    #[test]
    fn in_memory_sqlite_shell_errors() {
        let settings = Settings::configure_sqlite().memory().build().unwrap();
        let res = build_shell_command(&Config::with_settings(settings), true);
        assert!(res.is_err(), "expected an error, got {:?}", res);
    }
}
