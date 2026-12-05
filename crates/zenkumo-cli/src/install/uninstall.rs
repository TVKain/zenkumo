//! `zenkumo uninstall`: takes away what `zenkumo install` set up, keeping
//! the Instance folder unless asked not to.

use anyhow::{Result, bail};

use super::{Layout, Machine, Scope, Step, Unit};

/// Stops and removes the service and its binary; with `purge`, the
/// Instance folder too, once the user typed its path.
pub fn uninstall(machine: &dyn Machine, layout: &Layout, purge: bool) -> Result<()> {
    let Some(text) = machine.read(&layout.unit_file) else {
        if let Some(container) = machine.docker_zenkumo() {
            bail!(
                "Zenkumo runs here in Docker, in the container {container}: stop it with `docker compose down`. Nothing was changed."
            );
        }
        let other = match layout.scope {
            Scope::System => "; for a service of your own, add --user",
            Scope::User => "; for a system service, leave out --user",
        };
        bail!(
            "there is no Zenkumo service here, at {}{other}. Nothing was changed.",
            layout.unit_file.display()
        );
    };
    let unit = Unit::parse(&text, layout)
        .filter(|_| text.lines().any(|l| is_serve(l.trim())))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "{} doesn't run `zenkumo serve`, so `zenkumo install` didn't set it up; remove it by hand. Nothing was changed.",
                layout.unit_file.display()
            )
        })?;
    let home = unit.home.display().to_string();

    // Asked before anything changes, so a wrong answer changes nothing.
    if purge {
        machine.say(&format!(
            "This removes the Instance folder {home}, with the drive's Catalog. The files on the Storage Accounts stay, and can then be brought back only with `zenkumo restore` and the Passphrase."
        ));
        let Some(typed) = machine.type_in(&format!("To go on, type the folder's path, {home}: "))
        else {
            bail!("--purge needs you at a terminal to confirm. Nothing was changed.");
        };
        if typed.trim() != home {
            bail!("that isn't the Instance folder's path. Nothing was changed.");
        }
    }

    machine.run(&layout.systemctl(&["disable", "--now", "zenkumo"]))?;
    machine.run(&Step::Remove {
        path: layout.unit_file.clone(),
    })?;
    machine.run(&layout.systemctl(&["daemon-reload"]))?;
    machine.say("Stopped and removed the Zenkumo service.");
    // Only the binary `zenkumo install` puts in place.
    if unit.binary == layout.binary && machine.exists(&layout.binary) {
        machine.run(&Step::Remove {
            path: layout.binary.clone(),
        })?;
        machine.say(&format!("Removed {}.", layout.binary.display()));
    }

    if purge {
        machine.run(&Step::RemoveFolder {
            folder: unit.home.clone(),
        })?;
        machine.say(&format!("Removed the Instance folder {home}."));
    } else {
        machine.say(&format!(
            "The Instance folder is kept at {home}; `zenkumo install` picks it up again."
        ));
    }
    Ok(())
}

fn is_serve(line: &str) -> bool {
    line.strip_prefix("ExecStart=")
        .is_some_and(|exec| exec.split_whitespace().nth(1) == Some("serve"))
}
