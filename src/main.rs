use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind};
use ratatui::{
    buffer::Buffer,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Style, Stylize},
    symbols::border,
    text::{Line, Span, Text},
    widgets::{Block, Clear, Padding, Paragraph, Widget},
    DefaultTerminal, Frame,
};

static ASUS_EC_BIN: &str = "/usr/local/bin/asus-fan-control-ec";
static PATH_PLATFORM_PROFILE: &str = "/sys/firmware/acpi/platform_profile";

// Light (foreground) filled bar colors (same palette as thinkfan-tui)
static GREEN_LIGHT: Color = Color::Rgb(165, 183, 0); // #a5b700
static YELLOW_LIGHT: Color = Color::Rgb(227, 168, 43); // #e3a82b
static RED_LIGHT: Color = Color::Rgb(204, 31, 26); // #cc1f1a

// Dark (background) bar colors
static GREEN_DARK: Color = Color::Rgb(68, 68, 37); // #444425
static YELLOW_DARK: Color = Color::Rgb(94, 78, 40); // #5e4e28
static RED_DARK: Color = Color::Rgb(76, 32, 32); // #4c2020

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sorting {
    Name,
    Temp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FanCommand {
    None,
    Auto,
    Percent(u8),
    StepDelta(i16),
    CycleProfile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EcMode {
    Auto,
    Manual(u8),
    Unavailable,
}

fn main() -> io::Result<()> {
    let mut app = App::new();
    app.sync_ec_state();

    let mut terminal = ratatui::init();
    let app_result = app.run(&mut terminal);
    ratatui::restore();
    app_result
}

#[derive(Debug, Default, Clone)]
pub struct Input {
    name: String,
    temp: f64,
}

#[derive(Debug, Default, Clone)]
pub struct Adapter {
    name: String,
    inputs: Vec<Input>,
}

#[derive(Debug)]
pub struct App {
    exit: bool,
    show_help: bool,
    lines: Vec<String>,
    adapters: Vec<Adapter>,
    fan_command: FanCommand,
    current_error: String,
    visible_rows: usize,
    scroll_offset: usize,
    start_row: usize,
    end_row: usize,
    sorting: Sorting,
    asus_hwmon: Option<PathBuf>,
    ec_mode: EcMode,
    fan_rpm: Option<u32>,
    profile: String,
}

fn find_asus_hwmon() -> Option<PathBuf> {
    let entries = fs::read_dir("/sys/class/hwmon").ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(name) = fs::read_to_string(path.join("name")) {
            if name.trim() == "asus" {
                return Some(path);
            }
        }
    }
    None
}

fn parse_adapters(json_str: &str) -> Vec<Adapter> {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return Vec::new();
    };
    let Some(json_obj) = json.as_object() else {
        return Vec::new();
    };

    let mut adapters = Vec::new();

    for (adapter_name, adapter_val) in json_obj {
        let Some(adapter_obj) = adapter_val.as_object() else {
            continue;
        };

        let mut curr_inputs: Vec<(String, f64)> = Vec::new();
        for (input_key, input_val) in adapter_obj {
            let Some(input_obj) = input_val.as_object() else {
                continue;
            };

            for (temp_key, temp_val) in input_obj {
                if !temp_key.contains("temp") || !temp_key.contains("input") {
                    continue;
                }
                let Some(temp) = temp_val.as_f64() else {
                    continue;
                };
                if temp == 0.0 {
                    continue;
                }
                curr_inputs.push((input_key.clone(), temp));
            }
        }

        if curr_inputs.is_empty() {
            continue;
        }

        let mut adapter = Adapter {
            name: adapter_name.clone(),
            inputs: Vec::with_capacity(curr_inputs.len()),
        };

        for (name, temp) in curr_inputs {
            adapter.inputs.push(Input { name, temp });
        }
        adapters.push(adapter);
    }

    adapters
}

fn parse_ec_fan_info(output: &str) -> EcMode {
    if output.contains("Fan control: Manual") {
        for line in output.lines() {
            if let Some(idx) = line.find("PWM duty:") {
                let rest = &line[idx..];
                if let (Some(open), Some(close)) = (rest.find('('), rest.find("%)")) {
                    if open + 1 < close {
                        if let Ok(pct) = rest[open + 1..close].trim().parse::<u8>() {
                            return EcMode::Manual(pct.min(100));
                        }
                    }
                }
            }
        }
        return EcMode::Manual(0);
    }
    if output.contains("Fan control: EC automatic") {
        return EcMode::Auto;
    }
    EcMode::Unavailable
}

impl App {
    pub fn new() -> Self {
        Self {
            exit: false,
            show_help: false,
            lines: Vec::new(),
            adapters: Vec::new(),
            fan_command: FanCommand::None,
            current_error: String::new(),
            visible_rows: 0,
            scroll_offset: 0,
            start_row: 0,
            end_row: 0,
            sorting: Sorting::Temp,
            asus_hwmon: find_asus_hwmon(),
            ec_mode: EcMode::Auto,
            fan_rpm: None,
            profile: String::from("unknown"),
        }
    }

    pub fn run(&mut self, terminal: &mut DefaultTerminal) -> io::Result<()> {
        while !self.exit {
            self.read_temperatures();
            self.read_fan();

            if !self.current_error.is_empty() {
                self.lines.push(self.current_error.clone());
            }

            let terminal_height = terminal
                .size()
                .unwrap_or(ratatui::layout::Size::new(10000, 10000))
                .height as usize;

            self.visible_rows = terminal_height.saturating_sub(2 + 2 + self.lines.len()) & !1;

            let total_inputs: usize = self.adapters.iter().map(|a| a.inputs.len()).sum();
            let total_rows = total_inputs * 2;

            let max_scroll = total_rows.saturating_sub(self.visible_rows);
            self.scroll_offset = self.scroll_offset.min(max_scroll) & !1;

            self.start_row = self.scroll_offset;
            self.end_row = (self.scroll_offset + self.visible_rows).min(total_rows);

            terminal.draw(|frame| self.draw(frame))?;
            self.handle_events()?;
        }
        Ok(())
    }

    fn draw(&self, frame: &mut Frame) {
        frame.render_widget(self, frame.area());
        let area = frame.area();

        if self.show_help {
            let help_width = std::cmp::min(44, area.width);
            let help_height = std::cmp::min(21, area.height);
            let help_x = area.x + (area.width.saturating_sub(help_width)) / 2;
            let help_y = area.y + (area.height.saturating_sub(help_height)) / 2;
            let help_area = Rect::new(help_x, help_y, help_width, help_height);

            frame.render_widget(Clear, help_area);

            let help_text = Text::from(vec![
                Line::from("Fan control".bold()),
                Line::from("  0          0% (off)"),
                Line::from("  1-9        10%-90%"),
                Line::from("  + / -      Step speed +/- 5%"),
                Line::from("  A          Auto (EC)"),
                Line::from("  F          Full speed (100%)"),
                Line::from("  P          Cycle thermal profile"),
                Line::from(""),
                Line::from("Temperature".bold()),
                Line::from("  S          Toggle sorting"),
                Line::from("  Up/Down    Scroll up/down (j/k)"),
                Line::from("  PgUp/PgDn  Scroll page"),
                Line::from(""),
                Line::from("Global".bold()),
                Line::from("  ?          Toggle help window"),
                Line::from("  Esc        Close help window"),
                Line::from("  Q          Quit"),
            ]);

            Paragraph::new(help_text)
                .alignment(Alignment::Left)
                .block(
                    Block::bordered()
                        .title(Line::from(" Help ".bold()).centered())
                        .border_set(border::THICK)
                        .padding(Padding::uniform(1)),
                )
                .render(help_area, frame.buffer_mut());
        }
    }

    fn handle_events(&mut self) -> io::Result<()> {
        let timeout = Duration::from_secs_f32(1.0);
        if event::poll(timeout)? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    self.handle_key_event(key);
                }
            }
        }
        while event::poll(Duration::from_secs_f32(0.0))? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    self.handle_key_event(key);
                }
            }
        }
        self.apply_fan_command();
        Ok(())
    }

    fn handle_key_event(&mut self, key_event: KeyEvent) {
        match key_event.code {
            KeyCode::Char('?') => self.show_help = !self.show_help,
            KeyCode::Esc => self.show_help = false,
            KeyCode::Char('q') | KeyCode::Char('Q') => self.exit = true,
            KeyCode::Char('f') | KeyCode::Char('F') => self.fan_command = FanCommand::Percent(100),
            KeyCode::Char('a') | KeyCode::Char('A') => self.fan_command = FanCommand::Auto,
            KeyCode::Char('p') | KeyCode::Char('P') => self.fan_command = FanCommand::CycleProfile,
            KeyCode::Char('+') | KeyCode::Char('=') | KeyCode::Char(']') => {
                self.fan_command = FanCommand::StepDelta(5)
            }
            KeyCode::Char('-') | KeyCode::Char('[') => self.fan_command = FanCommand::StepDelta(-5),
            KeyCode::Char('0') => self.fan_command = FanCommand::Percent(0),
            KeyCode::Char('1') => self.fan_command = FanCommand::Percent(10),
            KeyCode::Char('2') => self.fan_command = FanCommand::Percent(20),
            KeyCode::Char('3') => self.fan_command = FanCommand::Percent(30),
            KeyCode::Char('4') => self.fan_command = FanCommand::Percent(40),
            KeyCode::Char('5') => self.fan_command = FanCommand::Percent(50),
            KeyCode::Char('6') => self.fan_command = FanCommand::Percent(60),
            KeyCode::Char('7') => self.fan_command = FanCommand::Percent(70),
            KeyCode::Char('8') => self.fan_command = FanCommand::Percent(80),
            KeyCode::Char('9') => self.fan_command = FanCommand::Percent(90),
            KeyCode::Char('s') | KeyCode::Char('S') => {
                self.sorting = match self.sorting {
                    Sorting::Name => Sorting::Temp,
                    Sorting::Temp => Sorting::Name,
                };
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.scroll_offset = self.scroll_offset.saturating_add(2);
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.scroll_offset = self.scroll_offset.saturating_sub(2);
            }
            KeyCode::PageDown => {
                self.scroll_offset = self.scroll_offset.saturating_add(self.visible_rows);
            }
            KeyCode::PageUp => {
                self.scroll_offset = self.scroll_offset.saturating_sub(self.visible_rows);
            }
            _ => {}
        }
    }

    fn sync_ec_state(&mut self) {
        if !Path::new(ASUS_EC_BIN).exists() {
            self.ec_mode = EcMode::Unavailable;
            return;
        }
        match Command::new("sudo")
            .args(["-n", ASUS_EC_BIN, "fan-info"])
            .output()
        {
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                self.ec_mode = parse_ec_fan_info(&stdout);
            }
            Err(_) => {
                self.ec_mode = EcMode::Unavailable;
            }
        }
    }

    fn read_fan(&mut self) {
        self.lines.clear();

        if self.asus_hwmon.is_none() {
            self.asus_hwmon = find_asus_hwmon();
        }

        self.fan_rpm = self.asus_hwmon.as_ref().and_then(|dir| {
            fs::read_to_string(dir.join("fan1_input"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
        });

        self.profile = fs::read_to_string(PATH_PLATFORM_PROFILE)
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "unknown".to_string());

        let status_str = match self.ec_mode {
            EcMode::Auto => "auto",
            EcMode::Manual(_) => "manual",
            EcMode::Unavailable => "readonly",
        };
        let speed_str = match self.fan_rpm {
            Some(rpm) => format!("{} RPM", rpm),
            None => "N/A".to_string(),
        };
        let level_str = match self.ec_mode {
            EcMode::Auto => "auto".to_string(),
            EcMode::Manual(pct) => format!("{}%", pct),
            EcMode::Unavailable => "N/A".to_string(),
        };

        self.lines.push(format!("{:<8} {:>12}", "status:", status_str));
        self.lines.push(format!("{:<8} {:>12}", "speed:", speed_str));
        self.lines.push(format!("{:<8} {:>12}", "level:", level_str));
        self.lines
            .push(format!("{:<8} {:>12}", "profile:", self.profile));
    }

    fn apply_fan_command(&mut self) {
        let cmd = self.fan_command;
        self.fan_command = FanCommand::None;

        match cmd {
            FanCommand::None => {}
            FanCommand::Auto => {
                self.run_ec_setp("-1", EcMode::Auto);
            }
            FanCommand::Percent(pct) => {
                let clamped = pct.min(100);
                self.run_ec_setp(&clamped.to_string(), EcMode::Manual(clamped));
            }
            FanCommand::StepDelta(delta) => {
                let base = match self.ec_mode {
                    EcMode::Manual(pct) => pct as i16,
                    EcMode::Auto | EcMode::Unavailable => 40,
                };
                let next = (base + delta).clamp(0, 100) as u8;
                self.run_ec_setp(&next.to_string(), EcMode::Manual(next));
            }
            FanCommand::CycleProfile => {
                let next = match self.profile.as_str() {
                    "quiet" => "Balanced",
                    "balanced" => "Performance",
                    _ => "Quiet",
                };
                match Command::new("asusctl")
                    .args(["profile", "set", next])
                    .output()
                {
                    Ok(out) if out.status.success() => {
                        self.current_error.clear();
                    }
                    Ok(out) => {
                        let err = String::from_utf8_lossy(&out.stderr);
                        self.current_error = format!("asusctl failed: {}", err.trim());
                    }
                    Err(e) => {
                        self.current_error = format!("Failed to run asusctl: {}", e);
                    }
                }
            }
        }
    }

    fn run_ec_setp(&mut self, arg: &str, expected_mode: EcMode) {
        if !Path::new(ASUS_EC_BIN).exists() {
            self.current_error = format!("Missing {}", ASUS_EC_BIN);
            return;
        }
        match Command::new("sudo")
            .args(["-n", ASUS_EC_BIN, "setp", arg])
            .output()
        {
            Ok(out) if out.status.success() => {
                self.ec_mode = expected_mode;
                self.current_error.clear();
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr);
                self.current_error = format!("EC setp {} failed: {}", arg, err.trim());
            }
            Err(e) => {
                self.current_error = format!("Failed to run {}: {}", ASUS_EC_BIN, e);
            }
        }
    }

    fn read_temperatures(&mut self) {
        match Command::new("sensors").arg("-j").output() {
            Ok(output) => {
                if let Ok(json_str) = std::str::from_utf8(&output.stdout) {
                    self.adapters = parse_adapters(json_str);
                }
            }
            Err(e) => {
                self.current_error = format!("Failed to run sensors: {}", e);
            }
        }
    }
}

fn lines_to_text(lines: &[String]) -> Text<'_> {
    Text::from(
        lines
            .iter()
            .map(|line| Line::from(line.clone()))
            .collect::<Vec<_>>(),
    )
}

impl Widget for &App {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let title_up = Line::from(" Fan Info ".bold());
        let title_down = Line::from(" Temperatures ".bold());
        let title_sort = match self.sorting {
            Sorting::Name => Line::from(" Sort by: Name "),
            Sorting::Temp => Line::from(" Sort by: Temp "),
        };

        let block_up = Block::bordered()
            .title(title_up.centered())
            .border_set(border::THICK);

        let block_down = Block::bordered()
            .title(title_down.centered())
            .title_bottom(
                Line::from(vec![" Press ".into(), "?".bold(), " for help ".into()]).right_aligned(),
            )
            .title_bottom(title_sort.left_aligned())
            .border_set(border::THICK);

        let areas = Layout::vertical([
            Constraint::Max(2 + self.lines.len() as u16),
            Constraint::Min(0),
        ])
        .split(area);

        // Top info block
        Paragraph::new(lines_to_text(&self.lines))
            .centered()
            .block(block_up)
            .render(areas[0], buf);

        // Layout for adapter content
        let inner_area = block_down.inner(areas[1]);
        let padded_area = Rect {
            x: inner_area.x + 1,
            y: inner_area.y,
            width: inner_area.width.saturating_sub(2),
            height: inner_area.height,
        };

        // Flatten all adapter inputs
        let mut rows: Vec<(&str, &str, f64)> = vec![];
        for adapter in &self.adapters {
            for input in &adapter.inputs {
                rows.push((&adapter.name, &input.name, input.temp));
            }
        }

        match self.sorting {
            Sorting::Name => {
                rows.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(b.1)));
            }
            Sorting::Temp => {
                rows.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            }
        }

        let total_rows = rows.len() * 2;
        let visible_rows = padded_area.height as usize & !1;

        let max_scroll = total_rows.saturating_sub(visible_rows);
        let start_row = self.scroll_offset.min(max_scroll);
        let end_row = (start_row + visible_rows).min(total_rows);

        let first_input = start_row / 2;
        let last_input = (end_row + 1) / 2;
        let visible_inputs = if first_input <= last_input && last_input <= rows.len() {
            &rows[first_input..last_input]
        } else {
            &[]
        };

        let mut constraints = Vec::with_capacity(visible_inputs.len() * 2);
        for _ in visible_inputs {
            constraints.push(Constraint::Length(1));
            constraints.push(Constraint::Length(1));
        }

        let chunks = Layout::vertical(constraints).split(padded_area);
        let show_scrollbar = total_rows > visible_rows;

        let mut i = 0;
        for (adapter_name, input_name, temp) in visible_inputs {
            let label = format!("{} | {}", adapter_name, input_name);
            let fill_ratio = (*temp / 100.0).clamp(0.0, 1.0);
            let dot_color = match fill_ratio {
                t if t < 0.45 => GREEN_LIGHT,
                t if t < 0.75 => YELLOW_LIGHT,
                _ => RED_LIGHT,
            };

            let temp_spans = Line::from(vec![
                Span::raw(format!("{}°C ", temp.round() as i32)),
                Span::styled("▊", Style::default().fg(dot_color)),
            ]);

            let row_chunks =
                Layout::horizontal([Constraint::Min(0), Constraint::Length(9)]).split(chunks[i]);

            Paragraph::new(Line::from(Span::raw(label))).render(row_chunks[0], buf);
            Paragraph::new(temp_spans)
                .alignment(Alignment::Right)
                .render(row_chunks[1], buf);
            i += 1;

            // Render bar
            let width = chunks[i].width as usize;
            let filled = (fill_ratio * width as f64).round() as usize;

            let spans: Vec<Span> = (0..width)
                .map(|idx| {
                    let ratio = idx as f64 / width.max(1) as f64;
                    let color = if idx < filled {
                        if ratio < 0.45 {
                            GREEN_LIGHT
                        } else if ratio < 0.75 {
                            YELLOW_LIGHT
                        } else {
                            RED_LIGHT
                        }
                    } else if ratio < 0.45 {
                        GREEN_DARK
                    } else if ratio < 0.75 {
                        YELLOW_DARK
                    } else {
                        RED_DARK
                    };
                    Span::styled("▀", Style::default().fg(color))
                })
                .collect();

            Paragraph::new(Line::from(spans)).render(chunks[i], buf);
            i += 1;
        }

        block_down.render(areas[1], buf);

        // Scrollbar integration
        let content_height = total_rows;
        let visible_height = visible_rows;
        let scrollbar_track_height = areas[1].height.saturating_sub(2);

        if show_scrollbar && scrollbar_track_height >= 3 && content_height > visible_height {
            let scroll_offset = self.scroll_offset.min(content_height - visible_height);
            let effective_scroll_range = content_height.max(visible_height);
            let thumb_area_height = scrollbar_track_height.saturating_sub(2);

            let thumb_height = ((visible_height as f64 / effective_scroll_range as f64)
                * thumb_area_height as f64)
                .round()
                .clamp(1.0, thumb_area_height as f64) as u16;

            let max_scroll_offset = content_height - visible_height;
            let max_thumb_start = thumb_area_height - thumb_height;
            let scroll_fraction = scroll_offset as f64 / max_scroll_offset as f64;
            let thumb_start = (scroll_fraction * max_thumb_start as f64).round() as u16;

            let scrollbar_x = areas[1].x + areas[1].width - 1;
            let track_top = areas[1].y + 2;
            let track_bottom = track_top + scrollbar_track_height - 2;

            buf[(scrollbar_x, track_top - 1)]
                .set_symbol("▲")
                .set_style(Style::default().fg(Color::Gray));

            buf[(scrollbar_x, track_bottom)]
                .set_symbol("▼")
                .set_style(Style::default().fg(Color::Gray));

            for idx in 0..thumb_area_height {
                let symbol = if idx >= thumb_start && idx < thumb_start + thumb_height {
                    "█"
                } else {
                    "░"
                };

                buf[(scrollbar_x, track_top + idx)]
                    .set_symbol(symbol)
                    .set_style(Style::default().fg(Color::Gray));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_zenbook_ux3404va_sensors() {
        let json_str = std::fs::read_to_string("testdata/sensors-zenbook-ux3404va.json").unwrap();
        let adapters = parse_adapters(&json_str);
        assert!(adapters.iter().any(|a| a.name == "coretemp-isa-0000"));
        assert!(adapters.iter().any(|a| a.name == "nvme-pci-0200"));
        assert!(adapters.iter().any(|a| a.name == "acpitz-acpi-0"));
        assert!(adapters.iter().any(|a| a.name == "iwlwifi_1-virtual-0"));
    }

    #[test]
    fn parses_ec_fan_info_modes() {
        let manual = "Fan count: 1 (0x30=1)\nFan control: Manual (0x31=1)\n  PWM duty: 102 (40%) (0x35=102)\n";
        assert_eq!(parse_ec_fan_info(manual), EcMode::Manual(40));

        let auto = "Fan count: 1 (0x30=1)\nFan control: EC automatic (0x31=0)\n";
        assert_eq!(parse_ec_fan_info(auto), EcMode::Auto);
    }
}
