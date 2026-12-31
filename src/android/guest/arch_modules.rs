//! Installing an Arch desktop or the AUR tools, during setup or beside a
//! running session.

use super::{
    arch_mirrors::rank_arch_mirrors_if_default,
    assets::GuestAssets,
    optional_apps::{root, run_pacman_lines, SetupAppsProgress},
};
use crate::core::{
    arch_shell::{
        self, parse_pacman_package_count, parse_pacman_step_progress,
        parse_pacman_total_download_bytes, shell_setup_step, ArchDesktopShell,
    },
    pacman_updates,
    provisioning::RuntimeArtifact,
};
use anyhow::Context;
use std::{
    fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

/// None means only AUR tools were requested from the running workspace.
pub fn install_arch_modules(
    install_aur: bool,
    desktop: Option<ArchDesktopShell>,
    apps: u32,
    report: SetupAppsProgress,
) -> anyhow::Result<()> {
    let shell = desktop.unwrap_or(ArchDesktopShell::Console);
    let graphics = shell != ArchDesktopShell::Console;
    let need_plasma =
        graphics && !shell.uses_hyprland() && !crate::core::distro::arch_has_plasma(&root());
    let label = match (install_aur, desktop) {
        (_, None) => "Setting up AUR".to_owned(),
        (true, Some(s)) => format!("Setting up AUR and {}", s.display_name()),
        (false, Some(s)) => format!("Setting up {}", s.display_name()),
    };
    report(0.01, format!("{label} (selecting fastest mirror)"));
    rank_arch_mirrors_if_default(&root());

    // Until first setup is done, a run cut short is picked up by the next.
    let first_setup = !RuntimeArtifact::is_installed(&root());
    let resumed = if first_setup {
        pacman_updates::begin_setup_install(&root())
            .context("could not note which packages are installed")?
    } else {
        None
    };
    let packages = arch_shell::packages(&root(), desktop, apps, need_plasma, install_aur);
    let again = resumed.as_deref().unwrap_or_default();
    if !again.is_empty() {
        log::warn!(
            "Arch setup was cut short; reinstalling {} packages",
            again.len()
        );
    }
    if !packages.is_empty() || !again.is_empty() {
        let mut names = packages;
        names.extend(again.iter().map(String::as_str));
        let options = match &resumed {
            // Files of a package cut short belong to none.
            Some(again) if again.is_empty() => "--needed --overwrite '*'",
            Some(_) => "--overwrite '*'",
            None => "--needed",
        };
        install_arch_packages(&label, options, &names, shell, &report)?;
    }
    if first_setup {
        pacman_updates::finish_setup_install(&root())?;
    }
    if need_plasma {
        if let Err(error) = GuestAssets::install(&root(), super::session_files::sync_kwin_wrapper) {
            log::warn!("optional-apps: {error}");
        }
        anyhow::ensure!(
            crate::core::distro::arch_has_plasma(&root()),
            "KWin or Plasma is missing after the install"
        );
    }
    if let Some(shell) = desktop {
        let steps = report.clone();
        run_shell_setup(shell, move |done, message| steps(done, message))?;
        anyhow::ensure!(
            shell.is_installed(&root()),
            "{} is incomplete",
            shell.display_name()
        );
    }
    report(
        1.0,
        format!(
            "{} ready",
            desktop.map_or("AUR", ArchDesktopShell::display_name)
        ),
    );
    Ok(())
}

/// Installs `packages`, reporting pacman's download and install progress.
fn install_arch_packages(
    label: &str,
    options: &str,
    packages: &[&str],
    shell: ArchDesktopShell,
    report: &SetupAppsProgress,
) -> anyhow::Result<()> {
    // Reserve extra progress room for shells that fetch external assets or build
    // from source so the bar advances steadily after pacman completes.
    let (dl_start, dl_span, inst_start, inst_span) = match shell {
        ArchDesktopShell::NextKde => (0.10_f32, 0.20_f32, 0.32_f32, 0.12_f32),
        ArchDesktopShell::IllogicalImpulse | ArchDesktopShell::Ambxst => {
            (0.10_f32, 0.36_f32, 0.48_f32, 0.24_f32)
        }
        // As the time goes for Plasma: downloading, pacman's checks, installing,
        // and its hooks at the end.
        _ => (0.03_f32, 0.35_f32, 0.48_f32, 0.39_f32),
    };
    let cmd = format!("pacman -Syu --noconfirm {options} {}", packages.join(" "));
    report(0.02, format!("{label} (refreshing package lists)"));

    let cache_dir = root().join("var/cache/pacman/pkg");
    let baseline_bytes = pacman_cache_bytes(&cache_dir);
    let state = Arc::new(Mutex::new(ExtrasProgressState {
        phase: ExtrasPhase::Syncing,
        total_download_bytes: None,
        total_packages: 0,
        installed_packages: 0,
        fraction: 0.02,
    }));
    let finished = Arc::new(AtomicBool::new(false));

    // Poll pacman's package cache every second during the download phase so
    // large single packages (like gcc) show live MB progress instead of
    // appearing frozen.
    let poller = {
        let state = Arc::clone(&state);
        let finished = Arc::clone(&finished);
        let report = report.clone();
        let label_owned = label.to_owned();
        thread::spawn(move || {
            let mut last_mb = u64::MAX;
            while !finished.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(750));
                if finished.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut st) = state.lock() else {
                    break;
                };
                if st.phase != ExtrasPhase::Downloading {
                    continue;
                }
                let downloaded = pacman_cache_bytes(&cache_dir).saturating_sub(baseline_bytes);
                let done_mb = downloaded / 1_000_000;
                if let Some(total_bytes) = st.total_download_bytes {
                    let total_mb = (total_bytes / 1_000_000).max(1);
                    let clamped_mb = done_mb.min(total_mb);
                    let ratio = (downloaded as f64 / total_bytes.max(1) as f64).clamp(0.0, 1.0);
                    let next_frac = dl_start + dl_span * ratio as f32;
                    if clamped_mb != last_mb || next_frac > st.fraction + 0.01 {
                        last_mb = clamped_mb;
                        st.fraction = st.fraction.max(next_frac);
                        let frac = st.fraction;
                        drop(st);
                        report(
                            frac,
                            format!("{label_owned}: downloading {clamped_mb} / {total_mb} MB"),
                        );
                    }
                } else if done_mb > 0 && done_mb != last_mb {
                    last_mb = done_mb;
                    let frac = st.fraction.max(dl_start + dl_span * 0.20);
                    st.fraction = frac;
                    drop(st);
                    report(frac, format!("{label_owned}: downloading ({done_mb} MB)"));
                }
            }
        })
    };

    let cb_report = report.clone();
    let cb_state = Arc::clone(&state);
    let label_owned = label.to_owned();
    let pacman_result = run_pacman_lines(&cmd, move |line| {
        let trimmed = line.trim();
        let Ok(mut st) = cb_state.lock() else {
            return;
        };
        if let Some(count) = parse_pacman_package_count(trimmed) {
            st.total_packages = count;
            return;
        }
        if let Some(bytes) = parse_pacman_total_download_bytes(trimmed) {
            st.total_download_bytes = Some(bytes);
            return;
        }
        if let Some((done, total)) = parse_pacman_step_progress(trimmed) {
            st.phase = ExtrasPhase::Installing;
            st.total_packages = total;
            st.installed_packages = done;
            let frac = st
                .fraction
                .max(inst_start + inst_span * (done as f32 / total.max(1) as f32));
            st.fraction = frac;
            drop(st);
            cb_report(frac, format!("{label_owned}: installing {done} of {total}"));
            return;
        }
        if trimmed.starts_with(":: Retrieving packages")
            || trimmed.ends_with("downloading...")
            || trimmed.starts_with("downloading ")
        {
            if st.phase == ExtrasPhase::Syncing {
                st.phase = ExtrasPhase::Downloading;
                st.fraction = st.fraction.max(dl_start);
                let frac = st.fraction;
                let total_mb = st.total_download_bytes.map(|b| (b / 1_000_000).max(1));
                drop(st);
                let msg = match total_mb {
                    Some(mb) => format!("{label_owned}: downloading 0 / {mb} MB"),
                    None => format!("{label_owned} (downloading)"),
                };
                cb_report(frac, msg);
            }
            return;
        }
        if trimmed.starts_with(":: Processing package changes")
            || trimmed.starts_with("installing ")
            || trimmed.starts_with("upgrading ")
        {
            let entering = st.phase != ExtrasPhase::Installing;
            st.phase = ExtrasPhase::Installing;
            if trimmed.starts_with("installing ") || trimmed.starts_with("upgrading ") {
                st.installed_packages = st.installed_packages.saturating_add(1);
            }
            let total = st.total_packages;
            let done = st.installed_packages;
            let frac = if total > 0 {
                st.fraction
                    .max(inst_start + inst_span * (done.min(total) as f32 / total as f32))
            } else {
                st.fraction.max(inst_start + inst_span * 0.15)
            };
            st.fraction = frac;
            if entering || (total > 0 && done <= total) {
                drop(st);
                let msg = if total > 0 && done > 0 {
                    format!("{label_owned}: installing {done} of {total}")
                } else {
                    format!("{label_owned} (installing)")
                };
                cb_report(frac, msg);
            }
        }
    });
    finished.store(true, Ordering::Relaxed);
    let _ = poller.join();
    pacman_result
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExtrasPhase {
    Syncing,
    Downloading,
    Installing,
}

struct ExtrasProgressState {
    phase: ExtrasPhase,
    total_download_bytes: Option<u64>,
    total_packages: u32,
    installed_packages: u32,
    fraction: f32,
}

fn pacman_cache_bytes(cache_dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|e| e.metadata().ok())
        .filter(fs::Metadata::is_file)
        .map(|m| m.len())
        .sum()
}

/// Runs a shell's setup script as root. The ones that download or build
/// report their steps through `report`; everything they print goes to the
/// optional-apps log.
pub(super) fn run_shell_setup(
    shell: ArchDesktopShell,
    report: impl Fn(f32, String) + Send + Sync + 'static,
) -> anyhow::Result<()> {
    let name = shell.display_name();
    let start = match shell {
        ArchDesktopShell::NextKde => 0.45,
        ArchDesktopShell::IllogicalImpulse | ArchDesktopShell::Ambxst => 0.74,
        _ => 0.92,
    };
    report(start, format!("Configuring {name}"));
    let reached = Mutex::new(start);
    let command = format!(
        "HOME=/root PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin {}",
        shell.setup_script()
    );
    run_pacman_lines(&command, move |line| {
        let Some((next, message)) = shell_setup_step(shell, line.trim()) else {
            return;
        };
        if let Ok(mut reached) = reached.lock() {
            // A long build prints a line per file.
            if next > *reached + 0.01 {
                *reached = next;
                report(next, message);
            }
        }
    })
    .with_context(|| format!("Could not set up {name}"))
}
