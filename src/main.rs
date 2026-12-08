use ratatui::{
    DefaultTerminal,
    crossterm::event::{self, Event, KeyCode},
    layout::{Constraint, Layout},
    style::Style,
    widgets::{Block, Paragraph, Row, Table, TableState},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    process::Command,
    time::Duration,
};

fn s(v: Option<&std::ffi::OsStr>) -> String {
    v.map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn modules_for(alias: &str) -> String {
    Command::new("modprobe")
        .args(["-R", alias])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn dkms_problems() -> Vec<String> {
    let run = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let run = run.trim();
    let out = Command::new("dkms")
        .arg("status")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let (mut all, mut ok) = (BTreeSet::new(), BTreeSet::new());
    for l in out.lines() {
        let mut p = l.split(", ");
        let (Some(m), Some(k)) = (p.next(), p.next()) else {
            continue;
        };
        let m = m.split('/').next().unwrap_or(m).to_string();
        if k == run && l.contains(": installed") {
            ok.insert(m.clone());
        }
        all.insert(m);
    }
    all.difference(&ok).cloned().collect()
}

fn scan() -> io::Result<Vec<[String; 4]>> {
    let mut drivers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut diags: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut e = udev::Enumerator::new()?;
    e.match_subsystem("usb")?;
    e.match_property("DEVTYPE", "usb_interface")?;
    for i in e.scan_devices()? {
        if let Some(p) = i.parent() {
            let key = p.syspath().to_string_lossy().into_owned();
            let d = i
                .driver()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or("-".into());
            if d == "-" {
                let mods = modules_for(&s(i.property_value("MODALIAS")));
                diags.entry(key.clone()).or_default().push(if mods.is_empty() {
                    "✗ nenhum módulo do kernel reconhece esta interface → driver externo (DKMS/AUR)".into()
                } else {
                    format!("✗ interface sem driver; módulo disponível: {mods}")
                });
            }
            drivers.entry(key).or_default().push(d);
        }
    }

    let mut e = udev::Enumerator::new()?;
    e.match_subsystem("usb")?;
    e.match_property("DEVTYPE", "usb_device")?;
    let mut rows = vec![];
    for d in e.scan_devices()? {
        let id = format!(
            "{}:{}",
            s(d.attribute_value("idVendor")),
            s(d.attribute_value("idProduct"))
        );
        let pick = |a: &str, b: &str| {
            let v = s(d.property_value(a));
            if v.is_empty() {
                s(d.property_value(b))
            } else {
                v
            }
        };
        let name = format!(
            "{} {}",
            pick("ID_VENDOR_FROM_DATABASE", "ID_VENDOR"),
            pick("ID_MODEL_FROM_DATABASE", "ID_MODEL")
        )
        .replace('_', " ");
        let key = d.syspath().to_string_lossy().into_owned();
        let drv = drivers.get(&key).map(|v| v.join(", ")).unwrap_or_default();
        let mut diag = diags
            .get(&key)
            .map(|v| v.join("\n"))
            .unwrap_or("✓ todas as interfaces têm driver".into());
        if diag.contains("driver externo") {
            diag.push_str(&format!("\nDispositivo: {name} ({id})\nCaminho provável:"));
            let ms = format!("/usr/share/usb_modeswitch/{id}");
            if Path::new(&ms).exists() {
                diag.push_str(&format!(
                    "\n - Pode estar em modo armazenamento: sudo usb_modeswitch -c {ms}"
                ));
            }
            diag.push_str(&format!(
                "\n - Procure no AUR: yay -Ss \"{name}\"\n - Pesquise: \"{id} linux driver\"\n - Veja erros: sudo dmesg | grep -i -E 'usb|firmware'"
            ));
        }
        rows.push([id, name, drv, diag]);
    }
    Ok(rows)
}

fn run(term: &mut DefaultTerminal) -> io::Result<()> {
    let monitor = udev::MonitorBuilder::new()?
        .match_subsystem_devtype("usb", "usb_device")?
        .listen()?;
    let mut rows = scan()?;
    let dkms = dkms_problems();
    let mut state = TableState::default().with_selected(0);
    loop {
        term.draw(|f| {
            let [top, bottom] =
                Layout::vertical([Constraint::Min(5), Constraint::Length(10)]).areas(f.area());
            let t = Table::new(
                rows.iter().map(|r| Row::new(r[..3].to_vec())),
                [
                    Constraint::Length(10),
                    Constraint::Percentage(50),
                    Constraint::Fill(1),
                ],
            )
            .header(Row::new(["ID", "Dispositivo", "Drivers"]))
            .row_highlight_style(Style::new().reversed())
            .block(Block::bordered().title(format!(
                " usbdoctor — ↑↓ navega, q sai{} ",
                if dkms.is_empty() {
                    String::new()
                } else {
                    format!(" — ⚠ DKMS sem build p/ este kernel: {}", dkms.join(", "))
                }
            )));
            f.render_stateful_widget(t, top, &mut state);

            let info = state
                .selected()
                .and_then(|i| rows.get(i))
                .map(|r| format!("{}  {}\nDrivers: {}\n{}", r[0], r[1], r[2], r[3]))
                .unwrap_or_default();
            f.render_widget(
                Paragraph::new(info).block(Block::bordered().title(" Detalhes ")),
                bottom,
            );
        })?;

        if event::poll(Duration::from_millis(500))? {
            if let Event::Key(k) = event::read()? {
                match k.code {
                    KeyCode::Char('q') => return Ok(()),
                    KeyCode::Down | KeyCode::Char('j') => state.select_next(),
                    KeyCode::Up | KeyCode::Char('k') => state.select_previous(),
                    _ => {}
                }
            }
        }

        if monitor.iter().count() > 0 {
            rows = scan()?;
        }
    }
}

fn main() -> io::Result<()> {
    let mut term = ratatui::init();
    let r = run(&mut term);
    ratatui::restore();
    r
}
