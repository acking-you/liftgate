//! Local client choices. No gateway discovery, even when a remote is selected.
use liftgate_cli_args::AccountCommand;
use liftgate_core::{
    accounts::{Accounts, Client, Login, Name},
    error::CliError,
    provider_cmd::{GatewaySync, add_local_account, link_account},
    state::StatePaths,
};

pub async fn run_account(paths: &StatePaths, command: AccountCommand) -> Result<(), CliError> {
    let root = paths.root();
    match command {
        AccountCommand::List => {
            let index = Accounts::read(root)?;
            if index.iter().next().is_none() {
                println!("No local accounts. Start with: lg account add codex work");
            }
            for client in Client::ALL {
                let choices: Vec<_> = index
                    .iter()
                    .filter(|a| a.supports(client))
                    .map(|a| {
                        let selected = if index.selected(client) == Some(a.id()) {
                            "*"
                        } else {
                            ""
                        };
                        let status = if a.home(root).is_err() {
                            " (unavailable)"
                        } else {
                            ""
                        };
                        format!("{selected}{}{status}", a.name())
                    })
                    .collect();
                if !choices.is_empty() {
                    println!(
                        "{:<14} {}   ·   lg native {}",
                        client.slug(),
                        choices.join("  "),
                        client.slug()
                    );
                }
            }
            if index.iter().next().is_some() {
                println!("* Next launch. Choose with lg account use <client> <name>.");
            }
        }
        AccountCommand::Add {
            client,
            name,
            no_browser,
            upstream,
        } => {
            let login = Login {
                client: client.parse()?,
                name: Name::try_from(name)?,
            };
            let added = add_local_account(paths, login, no_browser, upstream).await?;
            println!(
                "Saved local login '{}'. Open with lg native {client} --account {}",
                added.name(),
                added.name()
            );
        }
        AccountCommand::Use { client, name } => {
            let target = client.parse()?;
            let index = Accounts::read(root)?;
            let account = index.find(target, Some(&name))?;
            Accounts::select(root, target, account.id(), Some(index.revision()))?;
            println!("Next lg native {client} → {name}. Running clients keep their login.");
        }
        AccountCommand::Forget { client, name } => {
            let index = Accounts::read(root)?;
            let account = index.find(client.parse()?, Some(&name))?;
            Accounts::forget(root, account.id(), Some(index.revision()))?;
            println!("Forgot '{name}' in local launchers. Files and API providers were kept.");
        }
        AccountCommand::Link {
            client,
            name,
            provider_id,
        } => {
            let index = Accounts::read(root)?;
            let account = index.find(client.parse()?, Some(&name))?;
            let sync = link_account(paths, account, &provider_id).await?;
            println!("Created local API provider '{provider_id}' using '{name}'.");
            if matches!(sync, GatewaySync::ReloadFailed) {
                eprintln!("The local gateway could not reload. Restart it to apply this change.");
            }
        }
    }
    Ok(())
}
