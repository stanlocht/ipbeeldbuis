//! Command-line interface: options for the TUI and `playlist` / `info` commands.

use crate::cache;
use crate::config::{self, Config, PlaylistEntry};
use crate::redact::redact_url;
use crate::settings::ago;
use anyhow::{Result, bail};
use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "ipbeeldbuis",
    about = "IPTV stream picker",
    version,
    after_help = "Run without arguments to open your default playlist.\n\
                  Manage saved playlists with `ipbeeldbuis playlist --help`, \
                  or press `s` inside the app."
)]
pub struct Cli {
    /// Open this M3U URL or file. It is saved and becomes the default playlist
    /// (unless --no-save is given).
    #[arg(short, long, value_name = "URL_OR_PATH", conflicts_with = "playlist")]
    pub source: Option<String>,

    /// Name to save the --source playlist under (default: derived from the URL).
    #[arg(long, requires = "source")]
    pub name: Option<String>,

    /// EPG (XMLTV) URL to use with --source.
    #[arg(long, value_name = "URL", requires = "source")]
    pub epg: Option<String>,

    /// Open --source just this once, without saving it.
    #[arg(long, requires = "source")]
    pub no_save: bool,

    /// Open a saved playlist by number or name, and make it the default.
    #[arg(short, long, value_name = "NUMBER_OR_NAME")]
    pub playlist: Option<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// List, add, edit and remove saved playlists.
    #[command(visible_alias = "pl", alias = "playlists")]
    Playlist {
        #[command(subcommand)]
        action: PlaylistCmd,
    },
    /// Show where settings and cache are stored.
    Info,
}

#[derive(Subcommand)]
pub enum PlaylistCmd {
    /// Show saved playlists (passwords hidden).
    #[command(visible_alias = "ls")]
    List(ShowSecrets),
    /// Show one playlist in detail.
    Show {
        /// Playlist number or name.
        id: String,
        #[command(flatten)]
        secrets: ShowSecrets,
    },
    /// Save a new playlist.
    Add {
        /// M3U URL or path to a local .m3u file.
        url: String,
        /// Display name (default: derived from the URL).
        #[arg(short, long)]
        name: Option<String>,
        /// EPG (XMLTV) URL; by default the playlist's own url-tvg is used.
        #[arg(short, long, value_name = "URL")]
        epg: Option<String>,
        /// Make it the default playlist.
        #[arg(short, long)]
        default: bool,
    },
    /// Change a playlist's name, URL or EPG URL.
    Edit {
        /// Playlist number or name.
        id: String,
        #[arg(short, long)]
        name: Option<String>,
        #[arg(short, long)]
        url: Option<String>,
        #[arg(short, long, value_name = "URL", conflicts_with = "no_epg")]
        epg: Option<String>,
        /// Remove the EPG URL (use the playlist's own url-tvg again).
        #[arg(long)]
        no_epg: bool,
    },
    /// Delete a saved playlist.
    #[command(visible_alias = "rm")]
    Remove {
        /// Playlist number or name.
        id: String,
    },
    /// Set the playlist that opens on start-up.
    #[command(visible_alias = "use")]
    Default {
        /// Playlist number or name.
        id: String,
    },
    /// Download a playlist again next time it is opened.
    Refresh {
        /// Playlist number or name (default: all).
        id: Option<String>,
    },
}

#[derive(Args)]
pub struct ShowSecrets {
    /// Show passwords and tokens in URLs.
    #[arg(long)]
    pub show_secrets: bool,
}

pub fn run_command(cmd: Command) -> Result<()> {
    match cmd {
        Command::Info => info(),
        Command::Playlist { action } => playlist(action),
    }
}

fn info() -> Result<()> {
    let cfg = Config::load()?;
    println!("Settings  {}", config::config_path().display());
    println!("Cache     {}", cache::cache_dir().display());
    println!();
    match cfg.default_index() {
        Some(i) => println!(
            "{} saved playlist(s); default: {}. {}",
            cfg.playlists.len(),
            i + 1,
            cfg.playlists[i].name
        ),
        None => println!("No saved playlists. Add one with `ipbeeldbuis playlist add <URL>`."),
    }
    println!("Set IPBEELDBUIS_CONFIG_DIR to keep settings in another folder.");
    Ok(())
}

fn validate_source(url: &str) -> Result<()> {
    if cache::is_remote(url) || std::path::Path::new(url).is_file() {
        Ok(())
    } else if url.contains("://") {
        bail!("Only http:// and https:// URLs are supported.")
    } else {
        bail!("'{url}' is not a URL (http/https) or an existing file.")
    }
}

fn validate_epg(url: &str) -> Result<()> {
    if cache::is_remote(url) {
        Ok(())
    } else {
        bail!("The EPG URL must start with http:// or https://")
    }
}

fn playlist(action: PlaylistCmd) -> Result<()> {
    let mut cfg = Config::load()?;
    match action {
        PlaylistCmd::List(s) => {
            if cfg.playlists.is_empty() {
                println!("No saved playlists. Add one with `ipbeeldbuis playlist add <URL>`.");
                return Ok(());
            }
            for i in 0..cfg.playlists.len() {
                print_entry(&cfg, i, s.show_secrets, false);
            }
            if !s.show_secrets {
                println!("Passwords are hidden; add --show-secrets to show them.");
            }
        }
        PlaylistCmd::Show { id, secrets } => {
            let i = cfg.resolve(&id)?;
            print_entry(&cfg, i, secrets.show_secrets, true);
        }
        PlaylistCmd::Add {
            url,
            name,
            epg,
            default,
        } => {
            let url = url.trim().to_string();
            validate_source(&url)?;
            if let Some(e) = &epg {
                validate_epg(e)?;
            }
            if let Some(existing) = cfg.find_by_url(&url) {
                bail!(
                    "That URL is already saved as {}. {}.",
                    existing + 1,
                    cfg.playlists[existing].name
                );
            }
            let name = name.unwrap_or_else(|| config::derive_name(&url));
            let i = cfg.add(PlaylistEntry::new(name, url, epg));
            if default {
                cfg.set_default(i);
            }
            cfg.save()?;
            println!("Added playlist {}:", i + 1);
            print_entry(&cfg, i, false, false);
        }
        PlaylistCmd::Edit {
            id,
            name,
            url,
            epg,
            no_epg,
        } => {
            let i = cfg.resolve(&id)?;
            if name.is_none() && url.is_none() && epg.is_none() && !no_epg {
                bail!("Nothing to change: pass --name, --url, --epg or --no-epg.");
            }
            if let Some(u) = &url {
                let u = u.trim();
                validate_source(u)?;
                if let Some(other) = cfg.find_by_url(u).filter(|&o| o != i) {
                    bail!(
                        "That URL is already saved as {}. {}.",
                        other + 1,
                        cfg.playlists[other].name
                    );
                }
                cfg.set_url(i, u);
            }
            if let Some(e) = epg {
                validate_epg(&e)?;
                cfg.playlists[i].epg_url = Some(e);
            }
            if no_epg {
                cfg.playlists[i].epg_url = None;
            }
            if let Some(n) = name {
                cfg.rename(i, &n);
            }
            cfg.save()?;
            println!("Updated:");
            print_entry(&cfg, i, false, false);
        }
        PlaylistCmd::Remove { id } => {
            let i = cfg.resolve(&id)?;
            let removed = cfg.remove(i).expect("resolved index exists");
            cache::remove_cached_m3u(&removed.url);
            cfg.save()?;
            println!("Removed '{}'.", removed.name);
            if let Some(d) = cfg.default_index() {
                println!(
                    "Default playlist is now {}. {}.",
                    d + 1,
                    cfg.playlists[d].name
                );
            }
        }
        PlaylistCmd::Default { id } => {
            let i = cfg.resolve(&id)?;
            cfg.set_default(i);
            cfg.save()?;
            println!("'{}' now opens on start-up.", cfg.playlists[i].name);
        }
        PlaylistCmd::Refresh { id } => {
            let targets: Vec<usize> = match id {
                Some(id) => vec![cfg.resolve(&id)?],
                None => (0..cfg.playlists.len()).collect(),
            };
            for &i in &targets {
                let p = &mut cfg.playlists[i];
                p.last_fetched = 0;
                cache::remove_cached_m3u(&p.url);
                if let Some(e) = &p.epg_url {
                    crate::epg::remove_cached(e);
                }
            }
            cfg.save()?;
            println!(
                "{} playlist(s) will be downloaded again when opened.",
                targets.len()
            );
        }
    }
    Ok(())
}

fn print_entry(cfg: &Config, i: usize, show_secrets: bool, detailed: bool) {
    let p = &cfg.playlists[i];
    let shown = |u: &str| {
        if show_secrets {
            u.to_string()
        } else {
            redact_url(u)
        }
    };
    let marker = if cfg.default_index() == Some(i) {
        "  (default)"
    } else {
        ""
    };
    println!("{:>3}. {}{marker}", i + 1, p.name);
    println!("     URL      {}", shown(&p.url));
    println!(
        "     EPG      {}",
        p.epg_url
            .as_deref()
            .map_or("from playlist header".to_string(), shown)
    );
    if !cache::is_remote(&p.url) {
        println!("     Updated  local file, read on every start");
    } else {
        let cached = cache::load_cached_m3u(&p.url);
        let detail = match (&cached, detailed) {
            (Some(c), true) => {
                let channels = crate::m3u::parse(c);
                let groups: std::collections::HashSet<&str> =
                    channels.iter().map(|c| c.display_group()).collect();
                format!(
                    " · {} channels in {} groups cached",
                    channels.len(),
                    groups.len()
                )
            }
            (Some(_), false) => " · cached".to_string(),
            (None, _) => String::new(),
        };
        println!("     Updated  {}{detail}", ago(p.last_fetched));
    }
    println!();
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn source_flags_parse() {
        let cli = Cli::try_parse_from([
            "ipbeeldbuis",
            "--source",
            "http://h/x.m3u",
            "--name",
            "x",
            "--no-save",
        ])
        .unwrap();
        assert_eq!(cli.source.as_deref(), Some("http://h/x.m3u"));
        assert!(cli.no_save);
    }

    #[test]
    fn no_save_requires_source() {
        assert!(Cli::try_parse_from(["ipbeeldbuis", "--no-save"]).is_err());
    }

    #[test]
    fn playlist_subcommands_parse() {
        for args in [
            vec!["ipbeeldbuis", "playlist", "list"],
            vec!["ipbeeldbuis", "pl", "ls", "--show-secrets"],
            vec![
                "ipbeeldbuis",
                "playlist",
                "add",
                "http://h/x.m3u",
                "-n",
                "x",
                "-d",
            ],
            vec![
                "ipbeeldbuis",
                "playlist",
                "edit",
                "1",
                "--url",
                "http://h/y.m3u",
            ],
            vec!["ipbeeldbuis", "playlist", "rm", "1"],
            vec!["ipbeeldbuis", "playlist", "use", "x"],
            vec!["ipbeeldbuis", "playlist", "refresh"],
            vec!["ipbeeldbuis", "info"],
        ] {
            assert!(Cli::try_parse_from(&args).is_ok(), "{args:?}");
        }
    }
}
