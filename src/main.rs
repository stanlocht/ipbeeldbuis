mod cache;
mod cast_probe;
mod chromecast;
mod cli;
mod config;
mod epg;
mod input;
mod m3u;
mod player;
mod redact;
mod settings;
mod ts_codecs;
mod ui;
mod xtream;

use anyhow::Result;
use clap::Parser;
use config::{Config, PlaylistEntry};

fn main() -> Result<()> {
    let cli = cli::Cli::parse();

    if let Some(cmd) = cli.command {
        return cli::run_command(cmd);
    }

    // mpv preflight — fail fast before loading anything
    player::check_installed()?;

    let mut cfg = Config::load()?;

    // Which playlist to open first.
    let start = if let Some(source) = &cli.source {
        Some(open_source(&mut cfg, source, &cli)?)
    } else if let Some(id) = &cli.playlist {
        let idx = cfg.resolve(id)?;
        cfg.set_default(idx);
        cfg.save()?;
        Some(idx)
    } else {
        cfg.default_index()
    };

    run_tui(cfg, start)
}

/// `--source`: open a URL or file, and remember it as the default playlist
/// unless `--no-save` is given.
fn open_source(cfg: &mut Config, source: &str, cli: &cli::Cli) -> Result<usize> {
    let source = source.trim();
    let idx = match cfg.find_by_url(source) {
        Some(i) => {
            if let Some(epg) = &cli.epg {
                cfg.playlists[i].epg_url = Some(epg.clone());
            }
            if let Some(name) = &cli.name {
                cfg.rename(i, name);
            }
            i
        }
        None => {
            let name = cli
                .name
                .clone()
                .unwrap_or_else(|| config::derive_name(source));
            let mut entry = PlaylistEntry::new(name, source.to_string(), cli.epg.clone());
            entry.temporary = cli.no_save;
            cfg.add(entry)
        }
    };
    if !cli.no_save {
        cfg.set_default(idx);
        cfg.save()?;
        eprintln!(
            "Saved '{}' as your default playlist ({}).",
            cfg.playlists[idx].name,
            config::config_path().display()
        );
    }
    Ok(idx)
}

fn run_tui(mut cfg: Config, start: Option<usize>) -> Result<()> {
    let mut terminal = ui::setup_terminal()?;
    ui::splash(&mut terminal)?;
    let result = tui_loop(&mut terminal, &mut cfg, start);
    ui::restore_terminal(&mut terminal);
    result
}

fn tui_loop(terminal: &mut ui::Term, cfg: &mut Config, start: Option<usize>) -> Result<()> {
    let mut cast_status: Option<String> = None;
    let mut cast_session: Option<chromecast::CastSession> = None;
    let mut active = start;

    'main: loop {
        // No playlists yet: ask for one (Esc quits).
        if cfg.playlists.is_empty() {
            match settings::run_add_playlist(terminal, cfg)? {
                Some(i) => active = Some(i),
                None => return Ok(()),
            }
        }
        let idx = active
            .filter(|&i| i < cfg.playlists.len())
            .or_else(|| cfg.default_index())
            .unwrap_or(0);
        active = Some(idx);

        // Load the playlist; on failure let the user retry, fix it or quit.
        let (content, notice) = match load_playlist_content(terminal, cfg, idx) {
            Ok(ok) => ok,
            Err(e) => {
                let msg = redact::redact_in_text(&format!("{e:#}"), &cfg.playlists[idx].url);
                match ui::run_load_error(terminal, "Could not load playlist", &msg)? {
                    ui::LoadErrorChoice::Retry => continue 'main,
                    ui::LoadErrorChoice::Quit => return Ok(()),
                    ui::LoadErrorChoice::Settings => {
                        let out = settings::run_settings(terminal, cfg, None)?;
                        if out.quit {
                            return Ok(());
                        }
                        active = out.open;
                        continue 'main;
                    }
                }
            }
        };

        let channels = m3u::parse(&content);
        if channels.is_empty() {
            let first = content.lines().next().unwrap_or("").trim();
            let msg = format!(
                "'{}' contains no channels ({} bytes{}). Check the URL, or whether your subscription is still active.",
                cfg.playlists[idx].name,
                content.len(),
                if first.is_empty() || first.starts_with("#EXTM3U") {
                    String::new()
                } else {
                    format!(", starts with {:?}", ui::truncate(first, 60))
                }
            );
            let msg = redact::redact_in_text(&msg, &cfg.playlists[idx].url);
            match ui::run_load_error(terminal, "Empty playlist", &msg)? {
                ui::LoadErrorChoice::Retry => {
                    // Retrying a cached empty playlist is pointless: refetch.
                    cfg.playlists[idx].last_fetched = 0;
                    continue 'main;
                }
                ui::LoadErrorChoice::Quit => return Ok(()),
                ui::LoadErrorChoice::Settings => {
                    let out = settings::run_settings(terminal, cfg, None)?;
                    if out.quit {
                        return Ok(());
                    }
                    active = out.open;
                    continue 'main;
                }
            }
        }

        // EPG: prefer manually set URL, fall back to M3U header
        let header_epg = m3u::parse_epg_url(&content);
        let epg_url = cfg.playlists[idx].epg_url.clone().or(header_epg);
        let epg_data = match &epg_url {
            Some(url) => {
                ui::draw_loading(
                    terminal,
                    "Loading programme guide…",
                    &redact::redact_url(url),
                )?;
                epg::load(url)
            }
            None => None,
        };

        let mut app = ui::AppState::new(&channels, epg_data.as_ref());
        app.playlist_name = cfg.playlists[idx].name.clone();
        app.notice = notice;
        if epg_url.is_some() && epg_data.is_none() {
            app.notice = Some(app.notice.map_or("EPG unavailable".into(), |n| {
                format!("{n}; EPG unavailable")
            }));
        }

        loop {
            app.cast_status = cast_status.clone();
            match ui::run(terminal, &mut app)? {
                ui::Action::Play(ch) => {
                    let playlist_url = active
                        .and_then(|i| cfg.playlists.get(i))
                        .map(|p| p.url.clone())
                        .unwrap_or_default();
                    if !account_has_room(terminal, &playlist_url, &ch.url, "Play anyway?")? {
                        continue;
                    }
                    cast_status = None;
                    cast_session = None;
                    ui::restore_terminal(terminal);
                    let played = player::play(&ch.url, &ch.name);
                    *terminal = ui::setup_terminal()?;
                    if let Err(e) = played {
                        ui::run_error_popup(terminal, &format!("{e:#}"))?;
                    }
                }
                ui::Action::Cast(ch) => {
                    let playlist_url = active
                        .and_then(|i| cfg.playlists.get(i))
                        .map(|p| p.url.clone())
                        .unwrap_or_default();
                    handle_cast(
                        terminal,
                        &ch,
                        &playlist_url,
                        &mut cast_status,
                        &mut cast_session,
                    )?;
                }
                ui::Action::CastControl => {
                    handle_cast_control(terminal, &mut cast_status, &mut cast_session)?;
                }
                ui::Action::Quit => break 'main,
                ui::Action::AddPlaylist => {
                    if let Some(i) = settings::run_add_playlist(terminal, cfg)? {
                        active = Some(i);
                        continue 'main;
                    }
                }
                ui::Action::OpenSettings => {
                    let out = settings::run_settings(terminal, cfg, active)?;
                    if out.quit {
                        break 'main;
                    }
                    if out.reload || out.open.is_none() {
                        active = out.open;
                        continue 'main;
                    }
                    // Indices may have shifted (a playlist before it was deleted).
                    active = out.open;
                    if let Some(i) = active {
                        app.playlist_name = cfg.playlists[i].name.clone();
                    }
                }
            }
        }
    }
    Ok(())
}

fn handle_cast(
    terminal: &mut ui::Term,
    ch: &m3u::Channel,
    playlist_url: &str,
    cast_status: &mut Option<String>,
    cast_session: &mut Option<chromecast::CastSession>,
) -> Result<()> {
    use cast_probe::Verdict;
    let redactor = redact::Redactor::for_playlist(playlist_url);
    let mut log = vec![format!("=== {} · {}", cast_log_time(), ch.name)];
    let log_hint = format!("Details: {}", cache::cast_log_path().display());

    // 0. A full account (e.g. shared, someone else watching) makes the
    //    Chromecast's request fail, so say that up front.
    if !account_has_room(terminal, playlist_url, &ch.url, "Cast anyway?")? {
        log.push("Cancelled: account has no free connections.".into());
        cache::append_cast_log(&log);
        return Ok(());
    }

    // 1. Look at the stream first: most "stuck on the cast logo" cases can be
    //    predicted from here.
    ui::draw_cast_message(terminal, &format!("Checking the stream for {}…", ch.name))?;
    let probe = cast_probe::probe_for_cast(&ch.url);
    log.extend(probe.report(&redactor));
    let verdict = probe.verdict();
    match &verdict {
        Verdict::Unsupported(msg) => {
            cache::append_cast_log(&log);
            ui::run_error_popup(terminal, &format!("Can't cast {}. {msg}", ch.name))?;
            return Ok(());
        }
        Verdict::LikelyFails(msg) => {
            let go = ui::run_confirm_popup(
                terminal,
                "This will probably not play",
                &format!("{msg}\n\nCast anyway?"),
            )?;
            if !go {
                log.push("Cancelled by user after the stream check.".into());
                cache::append_cast_log(&log);
                return Ok(());
            }
        }
        Verdict::Ok | Verdict::Unsure(_) => {}
    }

    // 2. Find a Chromecast.
    ui::draw_cast_searching(terminal)?;
    let devices = chromecast::discover_devices(4);
    if devices.is_empty() {
        log.push("No Chromecast devices found.".into());
        cache::append_cast_log(&log);
        ui::run_error_popup(terminal, "No Chromecast devices found on network.")?;
        return Ok(());
    }
    let Some(idx) = ui::run_device_picker(terminal, &devices, &ch.name)? else {
        return Ok(());
    };
    let device = &devices[idx];

    // 3. Cast, and wait until the Chromecast actually plays (or says why not).
    let header = format!("Casting {} to {}…", ch.name, device.name);
    let result = chromecast::cast_and_watch(
        device,
        probe.cast_url(),
        &ch.name,
        probe.kind(),
        std::time::Duration::from_secs(25),
        false,
        &mut |line| {
            log.push(redactor.text(line));
            let shown = line.split_once("] ").map_or(line, |(_, rest)| rest);
            let _ = ui::draw_cast_message(terminal, &format!("{header}\n\n{shown}"));
        },
    );
    cache::append_cast_log(&log);

    let hint = match &verdict {
        Verdict::LikelyFails(m) | Verdict::Unsure(m) => format!("\n\nLikely cause: {m}"),
        _ => String::new(),
    };
    match result {
        Ok((session, chromecast::CastOutcome::Playing)) => {
            *cast_status = Some(format!("Casting: {}", ch.name));
            *cast_session = Some(session);
        }
        Ok((_, chromecast::CastOutcome::Failed(reason))) => {
            ui::run_error_popup(
                terminal,
                &format!(
                    "Cast failed: {}{hint}\n\n{log_hint}",
                    redactor.text(&reason)
                ),
            )?;
        }
        Ok((session, chromecast::CastOutcome::TimedOut(state))) => {
            // Keep the session so `c` can still stop it on the TV.
            *cast_status = Some(format!("Casting (not playing yet): {}", ch.name));
            *cast_session = Some(session);
            ui::run_error_popup(
                terminal,
                &format!(
                    "The Chromecast accepted the stream but hasn't started playing \
                     (still {state}).{hint}\n\nPress c to stop it. {log_hint}"
                ),
            )?;
        }
        Err(e) => {
            ui::run_error_popup(
                terminal,
                &format!(
                    "Cast failed: {}\n\n{log_hint}",
                    redactor.text(&format!("{e:#}"))
                ),
            )?;
        }
    }
    Ok(())
}

/// For Xtream accounts: warn when all connections are in use and ask
/// whether to go ahead. Returns true to continue. Silent when the provider
/// has no account API or doesn't answer.
fn account_has_room(
    terminal: &mut ui::Term,
    playlist_url: &str,
    channel_url: &str,
    question: &str,
) -> Result<bool> {
    let Some(account) = xtream::account_for(playlist_url, channel_url) else {
        return Ok(true);
    };
    ui::draw_cast_message(terminal, "Checking your IPTV account…")?;
    match xtream::connections(&account) {
        Some(c) if c.is_full() => ui::run_confirm_popup(
            terminal,
            "Account in use",
            &format!("{}\n\n{question}", xtream::full_warning(c)),
        ),
        _ => Ok(true),
    }
}

fn cast_log_time() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    epg::format_time(now)
}

fn handle_cast_control(
    terminal: &mut ui::Term,
    cast_status: &mut Option<String>,
    cast_session: &mut Option<chromecast::CastSession>,
) -> Result<()> {
    let device_name = match cast_session.as_ref() {
        Some(s) => s.device_name.clone(),
        None => return Ok(()),
    };

    match ui::run_cast_control_popup(terminal, &device_name)? {
        ui::CastControlAction::Pause => {
            if let Some(s) = cast_session.as_ref()
                && let Err(e) = chromecast::pause_session(s)
            {
                ui::run_error_popup(terminal, &format!("Pause failed: {e}"))?;
            }
        }
        ui::CastControlAction::Resume => {
            if let Some(s) = cast_session.as_ref()
                && let Err(e) = chromecast::resume_session(s)
            {
                ui::run_error_popup(terminal, &format!("Resume failed: {e}"))?;
            }
        }
        ui::CastControlAction::Stop => {
            let result = cast_session
                .as_ref()
                .map(chromecast::stop_session)
                .unwrap_or(Ok(()));
            if let Err(e) = result {
                ui::run_error_popup(terminal, &format!("Stop failed: {e}"))?;
            }
            // Clear session regardless — it's no longer usable after stop
            *cast_status = None;
            *cast_session = None;
        }
        ui::CastControlAction::Cancel => {}
    }
    Ok(())
}

/// Return the playlist text (from cache when fresh) and an optional notice
/// for the title bar. Falls back to a stale cached copy when offline.
fn load_playlist_content(
    terminal: &mut ui::Term,
    cfg: &mut Config,
    idx: usize,
) -> Result<(String, Option<String>)> {
    let entry = cfg.playlists[idx].clone();

    if !cache::is_remote(&entry.url) {
        ui::draw_loading(terminal, &format!("Reading {}…", entry.name), &entry.url)?;
        return Ok((m3u::fetch_or_read_raw(&entry.url)?, None));
    }

    if !cache::needs_refresh(&entry)
        && let Some(cached) = cache::load_cached_m3u(&entry.url)
    {
        return Ok((cached, None));
    }

    ui::draw_loading(
        terminal,
        &format!("Downloading {}…", entry.name),
        &redact::redact_url(&entry.url),
    )?;
    match m3u::fetch_url(&entry.url) {
        Ok(content) => {
            cfg.playlists[idx].last_fetched = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            cache::save_cached_m3u(&entry.url, &content);
            // Failing to record the fetch time only costs a re-download later.
            let _ = cfg.save();
            Ok((content, None))
        }
        Err(e) => match cache::load_cached_m3u(&entry.url) {
            Some(cached) if !m3u::parse(&cached).is_empty() => Ok((
                cached,
                Some(format!(
                    "Download failed, showing copy from {}",
                    settings::ago(entry.last_fetched)
                )),
            )),
            _ => Err(e),
        },
    }
}

#[cfg(test)]
mod tests {
    /// The Python wrapper downloads the GitHub release matching its own
    /// version, so both version numbers must be bumped together.
    #[test]
    fn python_package_version_matches_cargo() {
        let pyproject = include_str!("../pyproject.toml");
        let expected = format!("version = \"{}\"", env!("CARGO_PKG_VERSION"));
        assert!(
            pyproject.lines().any(|l| l.trim() == expected),
            "pyproject.toml must contain `{expected}`"
        );
    }
}
