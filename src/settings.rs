//! Playlist manager: the settings screen and the add/edit playlist form.

use crate::cache;
use crate::config::{self, Config, PlaylistEntry};
use crate::input::TextInput;
use crate::redact::redact_url;
use crate::ui::{ACCENT, BG, DIM, GROUP_COLOR, HIGHLIGHT_BG, Term, centered_rect_abs};
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
};

// ─── Add / edit form ──────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Name,
    Url,
    Epg,
}

impl Field {
    const ALL: [Field; 3] = [Field::Url, Field::Name, Field::Epg];

    fn label(self) -> &'static str {
        match self {
            Field::Name => "Name",
            Field::Url => "URL ",
            Field::Epg => "EPG ",
        }
    }
}

pub struct PlaylistForm {
    /// `Some(i)` when editing playlist `i`, `None` when adding.
    editing: Option<usize>,
    name: TextInput,
    url: TextInput,
    epg: TextInput,
    focus: Field,
    error: Option<String>,
}

pub struct FormValues {
    pub name: String,
    pub url: String,
    pub epg_url: Option<String>,
}

enum FormEvent {
    Pending,
    Cancel,
    Submit(FormValues),
}

impl PlaylistForm {
    fn add() -> Self {
        Self {
            editing: None,
            name: TextInput::default(),
            url: TextInput::default(),
            epg: TextInput::default(),
            focus: Field::Url,
            error: None,
        }
    }

    fn edit(idx: usize, entry: &PlaylistEntry) -> Self {
        Self {
            editing: Some(idx),
            name: TextInput::new(&entry.name),
            url: TextInput::new(&entry.url),
            epg: TextInput::new(entry.epg_url.as_deref().unwrap_or("")),
            focus: Field::Url,
            error: None,
        }
    }

    fn input_mut(&mut self, field: Field) -> &mut TextInput {
        match field {
            Field::Name => &mut self.name,
            Field::Url => &mut self.url,
            Field::Epg => &mut self.epg,
        }
    }

    fn input(&self, field: Field) -> &TextInput {
        match field {
            Field::Name => &self.name,
            Field::Url => &self.url,
            Field::Epg => &self.epg,
        }
    }

    fn move_focus(&mut self, delta: isize) {
        let pos = Field::ALL
            .iter()
            .position(|f| *f == self.focus)
            .unwrap_or(0) as isize;
        let n = Field::ALL.len() as isize;
        self.focus = Field::ALL[((pos + delta).rem_euclid(n)) as usize];
    }

    fn handle(&mut self, ev: &Event) -> FormEvent {
        match ev {
            Event::Paste(text) => {
                let focus = self.focus;
                self.input_mut(focus).insert_str(text.trim());
            }
            Event::Key(key) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Esc => return FormEvent::Cancel,
                KeyCode::Tab | KeyCode::Down => self.move_focus(1),
                KeyCode::BackTab | KeyCode::Up => self.move_focus(-1),
                KeyCode::Enter => match self.validate() {
                    Ok(v) => return FormEvent::Submit(v),
                    Err(e) => self.error = Some(e),
                },
                _ => {
                    let focus = self.focus;
                    if self.input_mut(focus).handle_key(*key) {
                        self.error = None;
                    }
                }
            },
            _ => {}
        }
        FormEvent::Pending
    }

    fn validate(&self) -> std::result::Result<FormValues, String> {
        let url = self.url.value().trim().to_string();
        if url.is_empty() {
            return Err("The playlist URL is required.".into());
        }
        if !cache::is_remote(&url) && !std::path::Path::new(&url).is_file() {
            return Err(if url.contains("://") {
                "Only http:// and https:// URLs are supported.".into()
            } else {
                "That is not a URL (http/https) or an existing file.".into()
            });
        }
        let epg = self.epg.value().trim().to_string();
        if !epg.is_empty() && !cache::is_remote(&epg) {
            return Err("The EPG URL must start with http:// or https://".into());
        }
        let name = self.name.value().trim();
        Ok(FormValues {
            name: if name.is_empty() {
                config::derive_name(&url)
            } else {
                name.to_string()
            },
            url,
            epg_url: (!epg.is_empty()).then_some(epg),
        })
    }
}

fn draw_form(f: &mut Frame, form: &PlaylistForm, reveal: bool) {
    let area = centered_rect_abs(90, 14, f.area());
    f.render_widget(Clear, area);
    let title = if form.editing.is_some() {
        " Edit playlist "
    } else {
        " Add playlist "
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(BG))
        .title(Span::styled(
            title,
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let field_w = inner.width.saturating_sub(9) as usize;
    let mut lines = vec![Line::raw("")];
    for field in Field::ALL {
        let focused = form.focus == field;
        let input = form.input(field);
        // Passwords stay hidden in fields you're not editing.
        let redacted = (!reveal && field != Field::Name).then(|| redact_url(input.value()));
        let mut value = input.render(field_w, focused, redacted.as_deref());
        if !focused && input.value().is_empty() {
            let hint = match field {
                Field::Name => "(optional — derived from the URL)",
                Field::Url => "http://… or /path/to/playlist.m3u",
                Field::Epg => "(optional — defaults to the playlist's url-tvg)",
            };
            value = Line::from(Span::styled(hint, Style::default().fg(DIM)));
        }
        let label_style = if focused {
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(DIM)
        };
        let marker = if focused { "▶ " } else { "  " };
        let mut spans = vec![
            Span::styled(marker, Style::default().fg(ACCENT)),
            Span::styled(format!("{}  ", field.label()), label_style),
        ];
        spans.extend(value.spans);
        lines.push(Line::from(spans));
        lines.push(Line::raw(""));
    }
    match &form.error {
        Some(e) => lines.push(Line::from(Span::styled(
            format!("  {e}"),
            Style::default().fg(Color::Rgb(255, 110, 110)),
        ))),
        None => lines.push(Line::raw("")),
    }
    lines.push(Line::raw(""));
    lines.push(Line::from(Span::styled(
        "Tab/↑↓ next field   ←→ move   Ctrl-U clear   Enter save   Esc cancel",
        Style::default().fg(DIM),
    )));
    f.render_widget(
        Paragraph::new(lines).alignment(Alignment::Left),
        inner.inner(ratatui::layout::Margin::new(1, 0)),
    );
}

/// Stand-alone "add playlist" form (first run, or `a` on the channel list).
/// Adds the playlist, makes it the default and saves. Returns its index.
pub fn run_add_playlist(terminal: &mut Term, cfg: &mut Config) -> Result<Option<usize>> {
    let mut form = PlaylistForm::add();
    let first_run = cfg.playlists.is_empty();
    loop {
        terminal.draw(|f| {
            f.render_widget(Block::default().style(Style::default().bg(BG)), f.area());
            if first_run {
                let top = Rect::new(0, 1, f.area().width, 2);
                f.render_widget(
                    Paragraph::new(vec![
                        Line::from(Span::styled(
                            "Welcome to ipbeeldbuis",
                            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                        )),
                        Line::from(Span::styled(
                            "Add your first M3U playlist to get started.",
                            Style::default().fg(DIM),
                        )),
                    ])
                    .alignment(Alignment::Center),
                    top,
                );
            }
            draw_form(f, &form, false);
        })?;
        let ev = event::read()?;
        if is_ctrl_c(&ev) {
            return Ok(None);
        }
        match form.handle(&ev) {
            FormEvent::Pending => {}
            FormEvent::Cancel => return Ok(None),
            FormEvent::Submit(v) => {
                let idx = cfg.add(PlaylistEntry::new(v.name, v.url, v.epg_url));
                cfg.set_default(idx);
                if let Err(e) = cfg.save() {
                    crate::ui::run_error_popup(terminal, &format!("Could not save: {e:#}"))?;
                }
                return Ok(Some(idx));
            }
        }
    }
}

fn is_ctrl_c(ev: &Event) -> bool {
    matches!(ev, Event::Key(KeyEvent { code: KeyCode::Char('c'), modifiers, .. })
        if modifiers.contains(KeyModifiers::CONTROL))
}

// ─── Settings screen ──────────────────────────────────────────────────────────

enum Mode {
    Browse,
    Form(PlaylistForm),
    ConfirmDelete,
}

struct State {
    list: ListState,
    mode: Mode,
    reveal: bool,
    status: Option<(String, bool)>, // (message, is_error)
    /// Index of the playlist currently loaded in the channel list.
    open: Option<usize>,
    reload: bool,
}

pub struct SettingsOutcome {
    /// Playlist to show next (`None`: the loaded one was deleted).
    pub open: Option<usize>,
    /// The channel list must be (re)loaded.
    pub reload: bool,
    pub quit: bool,
}

pub fn run_settings(
    terminal: &mut Term,
    cfg: &mut Config,
    open: Option<usize>,
) -> Result<SettingsOutcome> {
    let mut st = State {
        list: ListState::default(),
        mode: Mode::Browse,
        reveal: false,
        status: None,
        open,
        reload: false,
    };
    st.list
        .select((!cfg.playlists.is_empty()).then_some(open.unwrap_or(0)));

    loop {
        terminal.draw(|f| draw_settings(f, cfg, &mut st))?;
        let ev = event::read()?;
        if is_ctrl_c(&ev) {
            return Ok(SettingsOutcome {
                open: st.open,
                reload: st.reload,
                quit: true,
            });
        }

        // Modal states first.
        match &mut st.mode {
            Mode::Form(form) => {
                match form.handle(&ev) {
                    FormEvent::Pending => {}
                    FormEvent::Cancel => st.mode = Mode::Browse,
                    FormEvent::Submit(v) => {
                        let editing = form.editing;
                        st.mode = Mode::Browse;
                        apply_form(cfg, &mut st, editing, v);
                    }
                }
                continue;
            }
            Mode::ConfirmDelete => {
                if let Event::Key(k) = ev
                    && k.kind != KeyEventKind::Release
                {
                    if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y'))
                        && let Some(i) = st.list.selected()
                    {
                        delete(cfg, &mut st, i);
                        save(cfg, &mut st);
                    }
                    st.mode = Mode::Browse;
                }
                continue;
            }
            Mode::Browse => {}
        }

        let Event::Key(key) = ev else { continue };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let sel = st.list.selected();
        st.status = None;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                return Ok(SettingsOutcome {
                    open: st.open,
                    reload: st.reload,
                    quit: false,
                });
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(i) = sel {
                    st.list
                        .select(Some((i + 1).min(cfg.playlists.len().saturating_sub(1))));
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(i) = sel {
                    st.list.select(Some(i.saturating_sub(1)));
                }
            }
            KeyCode::Enter | KeyCode::Char('o') => {
                if let Some(i) = sel {
                    cfg.set_default(i);
                    save(cfg, &mut st);
                    let reload = st.reload || st.open != Some(i);
                    return Ok(SettingsOutcome {
                        open: Some(i),
                        reload,
                        quit: false,
                    });
                }
            }
            KeyCode::Char('a') => st.mode = Mode::Form(PlaylistForm::add()),
            KeyCode::Char('e') => {
                if let Some(i) = sel {
                    st.mode = Mode::Form(PlaylistForm::edit(i, &cfg.playlists[i]));
                }
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                if sel.is_some() {
                    st.mode = Mode::ConfirmDelete;
                }
            }
            KeyCode::Char('D') => {
                if let Some(i) = sel {
                    cfg.set_default(i);
                    save(cfg, &mut st);
                }
            }
            KeyCode::Char('r') => {
                if let Some(i) = sel {
                    let p = &mut cfg.playlists[i];
                    p.last_fetched = 0;
                    cache::remove_cached_m3u(&p.url);
                    if let Some(epg) = &p.epg_url {
                        crate::epg::remove_cached(epg);
                    }
                    let name = p.name.clone();
                    save(cfg, &mut st);
                    if st.open == Some(i) {
                        st.reload = true;
                    }
                    st.status = Some((
                        format!("'{name}' will be downloaded again when opened."),
                        false,
                    ));
                }
            }
            KeyCode::Char('v') => st.reveal = !st.reveal,
            _ => {}
        }
    }
}

fn apply_form(cfg: &mut Config, st: &mut State, editing: Option<usize>, v: FormValues) {
    match editing {
        Some(i) => {
            let old = cfg.playlists[i].clone();
            let name = cfg.rename(i, &v.name);
            cfg.set_url(i, &v.url);
            cfg.playlists[i].epg_url = v.epg_url;
            let changed =
                cfg.playlists[i].url != old.url || cfg.playlists[i].epg_url != old.epg_url;
            if changed && st.open == Some(i) {
                st.reload = true;
            }
            save(cfg, st);
            if st.status.is_none() {
                st.status = Some((format!("Saved '{name}'."), false));
            }
        }
        None => {
            if let Some(existing) = cfg.find_by_url(&v.url) {
                st.list.select(Some(existing));
                st.status = Some((
                    format!(
                        "That URL is already saved as '{}'.",
                        cfg.playlists[existing].name
                    ),
                    true,
                ));
                return;
            }
            let i = cfg.add(PlaylistEntry::new(v.name, v.url, v.epg_url));
            st.list.select(Some(i));
            save(cfg, st);
            if st.status.is_none() {
                st.status = Some((
                    format!("Added '{}'. Press Enter to open it.", cfg.playlists[i].name),
                    false,
                ));
            }
        }
    }
}

fn delete(cfg: &mut Config, st: &mut State, i: usize) {
    let Some(removed) = cfg.remove(i) else { return };
    cache::remove_cached_m3u(&removed.url);
    st.open = match st.open {
        Some(o) if o == i => {
            st.reload = true;
            None
        }
        Some(o) if o > i => Some(o - 1),
        other => other,
    };
    let n = cfg.playlists.len();
    st.list.select((n > 0).then(|| i.min(n - 1)));
    st.status = Some((format!("Deleted '{}'.", removed.name), false));
}

fn save(cfg: &Config, st: &mut State) {
    if let Err(e) = cfg.save() {
        st.status = Some((format!("Could not save: {e:#}"), true));
    }
}

pub fn ago(ts: u64) -> String {
    if ts == 0 {
        return "never".into();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let d = now.saturating_sub(ts);
    match d {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", d / 60),
        3600..86400 => format!("{} h ago", d / 3600),
        _ => {
            let days = d / 86400;
            format!("{days} day{} ago", if days == 1 { "" } else { "s" })
        }
    }
}

fn draw_settings(f: &mut Frame, cfg: &Config, st: &mut State) {
    let area = f.area();
    f.render_widget(Block::default().style(Style::default().bg(BG)), area);

    let hints = crate::ui::hint_lines(
        &[
            "↑↓ select",
            "Enter open",
            "a add",
            "e edit",
            "d delete",
            "D set default",
            "r re-download",
            "v show/hide passwords",
            "Esc back",
        ],
        area.width,
    );
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
            Constraint::Length(hints.len() as u16),
        ])
        .split(area);

    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                " Settings",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" — Playlists", Style::default().fg(DIM)),
            Span::styled(
                format!("   saved in {}", config::config_path().display()),
                Style::default().fg(Color::Rgb(60, 60, 80)),
            ),
        ])),
        layout[0],
    );

    let value_w = layout[1].width.saturating_sub(16) as usize;
    let shown = |u: &str| {
        let s = if st.reveal {
            u.to_string()
        } else {
            redact_url(u)
        };
        crate::ui::truncate(&s, value_w)
    };

    let items: Vec<ListItem> = cfg
        .playlists
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut head = vec![Span::styled(
                format!("{}. {}", i + 1, p.name),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            )];
            if st.open == Some(i) {
                head.push(Span::styled("  ● open", Style::default().fg(ACCENT)));
            }
            if cfg.default_index() == Some(i) {
                head.push(Span::styled(
                    "  ★ default",
                    Style::default().fg(GROUP_COLOR),
                ));
            }
            if p.temporary {
                head.push(Span::styled(
                    "  (not saved — started with --no-save)",
                    Style::default().fg(DIM),
                ));
            }
            let label =
                |s: &'static str| Span::styled(format!("   {s:<8}"), Style::default().fg(DIM));
            let epg = match &p.epg_url {
                Some(u) => Span::styled(shown(u), Style::default().fg(Color::White)),
                None => Span::styled("from playlist header", Style::default().fg(DIM)),
            };
            let updated = if cache::is_remote(&p.url) {
                ago(p.last_fetched)
            } else {
                "local file, read on every start".into()
            };
            ListItem::new(Text::from(vec![
                Line::from(head),
                Line::from(vec![
                    label("URL"),
                    Span::styled(shown(&p.url), Style::default().fg(Color::White)),
                ]),
                Line::from(vec![label("EPG"), epg]),
                Line::from(vec![
                    label("Updated"),
                    Span::styled(updated, Style::default().fg(DIM)),
                ]),
                Line::raw(""),
            ]))
        })
        .collect();

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(DIM))
        .style(Style::default().bg(BG))
        .title(Span::styled(
            format!(" Playlists ({}) ", cfg.playlists.len()),
            Style::default().fg(ACCENT),
        ))
        .title_bottom(Span::styled(
            if st.reveal {
                " passwords visible — v to hide "
            } else {
                " passwords hidden — v to show "
            },
            Style::default().fg(DIM),
        ));
    if items.is_empty() {
        f.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::from(Span::styled(
                    "  No saved playlists. Press a to add one.",
                    Style::default().fg(DIM),
                )),
            ])
            .block(block),
            layout[1],
        );
    } else {
        f.render_stateful_widget(
            List::new(items)
                .block(block)
                .highlight_style(Style::default().bg(HIGHLIGHT_BG))
                .highlight_symbol("▶ "),
            layout[1],
            &mut st.list,
        );
    }

    // Status line
    let status = match (&st.mode, &st.status) {
        (Mode::ConfirmDelete, _) => {
            let name = st
                .list
                .selected()
                .and_then(|i| cfg.playlists.get(i))
                .map_or("", |p| p.name.as_str());
            Line::from(Span::styled(
                format!(" Delete '{name}'? Press y to confirm, any other key to cancel."),
                Style::default()
                    .fg(Color::Rgb(255, 110, 110))
                    .add_modifier(Modifier::BOLD),
            ))
        }
        (_, Some((msg, true))) => Line::from(Span::styled(
            format!(" {msg}"),
            Style::default().fg(Color::Rgb(255, 110, 110)),
        )),
        (_, Some((msg, false))) => {
            Line::from(Span::styled(format!(" {msg}"), Style::default().fg(ACCENT)))
        }
        _ => Line::raw(""),
    };
    f.render_widget(Paragraph::new(status).wrap(Wrap { trim: true }), layout[2]);

    f.render_widget(Paragraph::new(hints), layout[3]);

    if let Mode::Form(form) = &st.mode {
        draw_form(f, form, st.reveal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form_with(url: &str, name: &str, epg: &str) -> PlaylistForm {
        let mut f = PlaylistForm::add();
        f.url = TextInput::new(url);
        f.name = TextInput::new(name);
        f.epg = TextInput::new(epg);
        f
    }

    #[test]
    fn form_requires_url() {
        assert!(form_with("", "x", "").validate().is_err());
    }

    #[test]
    fn form_rejects_unsupported_scheme() {
        assert!(form_with("ftp://h/x.m3u", "", "").validate().is_err());
    }

    #[test]
    fn form_derives_name_when_blank() {
        let v = form_with(
            "http://tv.example.com/get.php?username=u&password=p",
            "",
            "",
        )
        .validate()
        .unwrap();
        assert_eq!(v.name, "tv.example.com");
        assert_eq!(v.epg_url, None);
    }

    #[test]
    fn form_accepts_existing_local_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list.m3u");
        std::fs::write(&path, "#EXTM3U\n").unwrap();
        let v = form_with(path.to_str().unwrap(), "", "")
            .validate()
            .unwrap();
        assert_eq!(v.name, "list");
    }

    #[test]
    fn form_rejects_non_http_epg() {
        assert!(
            form_with("http://h/x.m3u", "", "file.xml")
                .validate()
                .is_err()
        );
    }

    #[test]
    fn delete_open_playlist_requests_reload() {
        let mut cfg = Config::default();
        cfg.add(PlaylistEntry::new("a".into(), "http://a".into(), None));
        cfg.add(PlaylistEntry::new("b".into(), "http://b".into(), None));
        cfg.add(PlaylistEntry::new("c".into(), "http://c".into(), None));
        let mut st = State {
            list: ListState::default(),
            mode: Mode::Browse,
            reveal: false,
            status: None,
            open: Some(2),
            reload: false,
        };
        // Deleting one before the open playlist shifts its index.
        delete(&mut cfg, &mut st, 0);
        assert_eq!(st.open, Some(1));
        assert!(!st.reload);
        delete(&mut cfg, &mut st, 1);
        assert_eq!(st.open, None);
        assert!(st.reload);
    }

    #[test]
    fn ago_formats() {
        assert_eq!(ago(0), "never");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(ago(now), "just now");
        assert_eq!(ago(now - 2 * 86400), "2 days ago");
    }
}
