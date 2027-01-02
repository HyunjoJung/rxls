//! Standard-I/O entry point for the rxls MCP server.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use rmcp::transport::async_rw::AsyncRwTransport;
use rmcp::{RoleServer, ServiceExt};
use rxls_mcp::{BoundedLineReader, RxlsMcpServer, ServerConfig};

#[derive(Debug, PartialEq, Eq)]
enum CliAction {
    Run(Vec<PathBuf>),
    Help,
    Version,
}

#[tokio::main]
async fn main() {
    if let Err(message) = run().await {
        eprintln!("rxls-mcp: {message}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let roots = match parse_args_from(std::env::args_os().skip(1))? {
        CliAction::Run(roots) => roots,
        CliAction::Help => {
            println!(
                "rxls-mcp {}\n\nUSAGE:\n    rxls-mcp [--root <DIRECTORY> | --root=<DIRECTORY>]...\n\nDefaults to the current directory when no root is supplied.",
                env!("CARGO_PKG_VERSION")
            );
            return Ok(());
        }
        CliAction::Version => {
            println!("rxls-mcp {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
    };
    let config = ServerConfig::new(roots)?;
    let server = RxlsMcpServer::new(config);
    let input = BoundedLineReader::new(tokio::io::stdin());
    let transport = AsyncRwTransport::<RoleServer, _, _>::new_server(input, tokio::io::stdout());
    let service = server
        .serve(transport)
        .await
        .map_err(|source| format!("could not start MCP service: {source}"))?;
    service
        .waiting()
        .await
        .map_err(|source| format!("MCP service stopped with an error: {source}"))?;
    Ok(())
}

fn parse_args_from<I>(args: I) -> Result<CliAction, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut args = args.into_iter();
    let mut roots = Vec::new();
    while let Some(argument) = args.next() {
        if argument == "--root" {
            let root = args
                .next()
                .ok_or_else(|| "--root requires a directory path".to_string())?;
            if root.is_empty() {
                return Err("--root requires a directory path".to_string());
            }
            roots.push(PathBuf::from(root));
        } else if let Some(root) = strip_root_equals(&argument) {
            if root.is_empty() {
                return Err("--root requires a directory path".to_string());
            }
            roots.push(PathBuf::from(root));
        } else if argument == "--help" || argument == "-h" {
            return Ok(CliAction::Help);
        } else if argument == "--version" || argument == "-V" {
            return Ok(CliAction::Version);
        } else {
            return Err(format!(
                "unknown argument: {} (use --help)",
                argument.to_string_lossy()
            ));
        }
    }
    if roots.is_empty() {
        roots.push(
            std::env::current_dir()
                .map_err(|_| "could not read the process current directory".to_string())?,
        );
    }
    Ok(CliAction::Run(roots))
}

fn strip_root_equals(argument: &OsStr) -> Option<OsString> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        argument
            .as_bytes()
            .strip_prefix(b"--root=")
            .map(|rest| OsString::from_vec(rest.to_vec()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        const PREFIX: [u16; 7] = [
            b'-' as u16,
            b'-' as u16,
            b'r' as u16,
            b'o' as u16,
            b'o' as u16,
            b't' as u16,
            b'=' as u16,
        ];
        let units: Vec<u16> = argument.encode_wide().collect();
        units.strip_prefix(&PREFIX).map(OsString::from_wide)
    }
    #[cfg(not(any(unix, windows)))]
    {
        argument
            .to_str()
            .and_then(|value| value.strip_prefix("--root="))
            .map(OsString::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_root_space_and_equals_forms() {
        let parsed = parse_args_from([
            OsString::from("--root"),
            OsString::from("dir-a"),
            OsString::from("--root=dir-b"),
        ])
        .expect("parse both --root forms");
        assert_eq!(
            parsed,
            CliAction::Run(vec![PathBuf::from("dir-a"), PathBuf::from("dir-b")])
        );
    }

    #[test]
    fn rejects_empty_root_values_and_unknown_flags() {
        assert!(parse_args_from([OsString::from("--root=")]).is_err());
        assert!(parse_args_from([OsString::from("--root"), OsString::from("")]).is_err());
        assert!(parse_args_from([OsString::from("--root")]).is_err());
        assert!(parse_args_from([OsString::from("--unknown")]).is_err());
    }
}
