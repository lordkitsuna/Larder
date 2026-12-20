//! `larder admin ...`: administrative commands run from the shell.

use std::io;
use std::io::BufRead;
use std::io::IsTerminal;

use larder_core::InvalidUsername;
use larder_core::Role;
use larder_core::Username;
use larder_service::AuthError;

use crate::config::Config;
use crate::serve::ServeError;
use crate::serve::connect;

/// Why an admin command failed.
#[derive(Debug, thiserror::Error)]
pub enum AdminError {
    #[error(transparent)]
    InvalidUsername(#[from] InvalidUsername),
    #[error("cannot read the password: {0}")]
    ReadPassword(io::Error),
    #[error("the two passwords differ")]
    PasswordMismatch,
    #[error(transparent)]
    Connect(#[from] ServeError),
    #[error(transparent)]
    Auth(#[from] AuthError),
}

/// Creates an account, reading its password from the terminal or stdin.
pub async fn create_user(
    config: &Config,
    username: &str,
    display_name: &str,
    role: Role,
) -> Result<(), AdminError> {
    let username: Username = username.parse()?;
    let password = read_password()?;
    let database = connect(config).await?;
    larder_service::create_user(&database, &username, display_name, &password, role).await?;
    let kind = if role.is_admin() {
        "administrator"
    } else {
        "user"
    };
    println!("created {kind} {username}");
    Ok(())
}

fn read_password() -> Result<String, AdminError> {
    if io::stdin().is_terminal() {
        let first = rpassword::prompt_password("Password: ").map_err(AdminError::ReadPassword)?;
        let second =
            rpassword::prompt_password("Repeat password: ").map_err(AdminError::ReadPassword)?;
        if first == second {
            Ok(first)
        } else {
            Err(AdminError::PasswordMismatch)
        }
    } else {
        let mut line = String::new();
        io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(AdminError::ReadPassword)?;
        Ok(line.trim_end_matches(['\n', '\r']).to_owned())
    }
}
