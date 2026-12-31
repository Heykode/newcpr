use std::{error::Error, io};

use provider_openai::ensure_rustls_provider;

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    ensure_rustls_provider();
    let mut arguments = gateway_host::system_update::startup_arguments()?;
    let command = arguments
        .next()
        .map(|value| {
            value
                .into_string()
                .map_err(|_| invalid_cli("command must be UTF-8"))
        })
        .transpose()?;
    match command.as_deref() {
        None | Some("serve") => {
            reject_extra_arguments(arguments)?;
            runtime()?.block_on(codex_proxy_rs::bootstrap::run())?;
            Ok(())
        }
        Some("migrate") => {
            use codex_proxy_rs::bootstrap::migration_config;
            use gateway_store::{MigrationCheck, MigrationMode};

            let option = arguments.next();
            reject_extra_arguments(arguments)?;
            match option.as_deref() {
                None => runtime()?.block_on(migration_config()?.migrate(MigrationMode::Full))?,
                Some(flag) if flag == "--rolling" => {
                    runtime()?.block_on(migration_config()?.migrate(MigrationMode::Rolling))?;
                }
                Some(flag) if flag == "--check" => {
                    match runtime()?.block_on(migration_config()?.check())? {
                        MigrationCheck::Current { version } => {
                            println!("schema=current database={version} target={version}")
                        }
                        MigrationCheck::Rolling { database, target } => {
                            println!("schema=rolling database={database} target={target}")
                        }
                        MigrationCheck::Rollback { database, target } => {
                            println!("schema=rollback database={database} target={target}")
                        }
                    }
                }
                Some(_) => return Err(invalid_cli("expected migrate [--check|--rolling]").into()),
            }
            Ok(())
        }
        Some(command) => Err(invalid_cli(&format!(
            "unknown command {command:?}; expected serve or migrate"
        ))
        .into()),
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, io::Error> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
}

fn reject_extra_arguments(mut arguments: impl Iterator) -> Result<(), io::Error> {
    if arguments.next().is_some() {
        return Err(invalid_cli("unexpected extra command arguments"));
    }
    Ok(())
}

fn invalid_cli(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
