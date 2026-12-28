//! What usually comes next, until the user shows otherwise.

use super::lexicon::{normalised, Lexicon, Node};
use super::{Candidate, Context, Engine, Kind};
use std::collections::{BinaryHeap, HashMap};
use std::sync::OnceLock;

/// `previous: next next`, one context a line; `^` is a sentence's start.
const TABLE: &str = include_str!("next-words-en.txt");

/// Everyday words of a Linux desktop that no general word list has. Typed
/// exactly, they are left alone.
const TERMS: &str = "acpi adb alacritty alsa ansible apk apt args arg auth autostart aws awk bash \
backend backends backtrace bashrc bios bool boolean brb btrfs btw bwrap cargo cfg chgrp chmod \
chown chroot citrix clang cli cmake cmd codec codecs concat conf config configs const cpu cron \
crontab crypto css csv ctrl curl daemon datetime dbus dconf deb debian debug dequeue dev devops dhcp diff \
dir dirs distro distros django dmesg dns dnf doas dotfile dotfiles dpkg driverless echo efi egrep \
elif emacs endian enum enums env eof epoch esc eslint etc eval exe exec exfat ext faq fcitx fd fdisk ffmpeg \
fgrep filename filenames filesystem filesystems firefox firefoxes firmware flatpak flatpaks fontconfig \
fontend foreach frontend frontends fsck fstab ftp func fwupd fyi gcc gdb gdk getconf getenv gif gimp git \
github gitignore gitlab glib glibc gnome golang gpg gpu gpus grep grub gtk gui guis gzip haha hahaha hdmi \
hdr hostname hostnames href htop html http https hyprctl hyprland ide idk imo img init initramfs inkscape \
inode inodes int io iops ip ipc ipv iso iwctl jpeg jpg journalctl jq js json jsx kde kdenlive kdialog kernel \
keycode keymap keymaps konsole krita kubectl kubernetes kvm kwin lan laravel latex libc libreoffice linux \
lldb llm lmao lmk localhost lol ls lsblk lscpu lspci lsusb lua luks lvm macos makefile mariadb markdown \
matplotlib mesa mkdir mkfs mongodb mount mpv mysql namespace namespaces nano nas neovim netstat nfs nginx ngl ninja nmap \
nodejs noexec npm npx nsfw ntfs ntp null numpy nvidia nvim nvme nvm obs ocr omw onedrive opengl openssl openssh \
opensuse os oss pacman pandas param params passwd pavucontrol pci pdf perl pgrep php pid pids ping pipewire pkexec pkg \
pkgs pkill plasmashell plugin plugins pnpm png podman popen postgres postgresql powershell ppa preload \
printf println proc procfs ps psql pulseaudio pwd py pytest python pytorch qemu qt readme readonly realloc \
rebase recv redis redhat refactor refactored refactoring regex regexes repo repos retroarch rgb rm rmdir \
rofi root rootfs rpm rsync rust rustc rustfmt rustup samba sandboxed sandboxing scp screenshot screenshots \
sed selinux sftp sh sha shader shaders shebang shm smh smtp solaris sql sqlite src ssd ssh sshd ssid ssl stderr \
stdin stdlib stdout strace struct structs stylesheet subdir subfolder subprocess subreddit subvolume sudo sudoers \
svg swapfile sway symlink symlinks sysadmin sysctl sysfs syslog systemctl systemd tailwind tar tarball tbh tcp \
teardown telnet tensorflow tldr tls tmp tmpfs tmux todo todos tooltip tooltips touchpad touchpads trackpad traceback \
tty typedef typescript ubuntu udev udp ufw ui uid umask umount uname undef unicode unix unmount untar unzip \
uptime uri url urls usb usermod username usernames usr utf utils uuid ux valgrind var vim vimrc virtualbox \
virtualenv virtualization vlan vlc vm vmware vms vnc vpn vps vscode vscodium vsync vue vulkan waybar wayland webapp \
webhook webhooks webkit weechat wget whoami wifi wip wireguard wlan wlroots wofi wtf www xargs xcode xdg xfce \
xhtml xml xorg xterm xwayland xz yaml yay yml zfs zip zsh zshrc zypper";

type Table = HashMap<&'static str, Vec<&'static str>>;

fn table() -> &'static Table {
    static PARSED: OnceLock<Table> = OnceLock::new();
    PARSED.get_or_init(|| {
        TABLE
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.split_once(": "))
            .map(|(context, next)| (context, next.split_whitespace().collect()))
            .collect()
    })
}

/// How many contexts the English table has.
pub fn context_count() -> usize {
    table().len()
}

fn sorted_terms() -> &'static [&'static str] {
    static SORTED: OnceLock<Vec<&'static str>> = OnceLock::new();
    SORTED.get_or_init(|| {
        let mut terms: Vec<&str> = TERMS.split_whitespace().collect();
        terms.sort_unstable();
        terms
    })
}

pub(super) fn is_term(typed: &str) -> bool {
    sorted_terms().binary_search(&typed).is_ok()
}

/// Those that start with `typed`.
pub(super) fn terms(typed: &str) -> impl Iterator<Item = &'static str> + '_ {
    let terms = sorted_terms();
    let from = terms.partition_point(|term| *term < typed);
    terms[from..]
        .iter()
        .copied()
        .take_while(move |term| term.starts_with(typed))
}

fn from_table(context: &Context) -> Vec<(&'static str, f32)> {
    let mut found: Vec<(&str, f32)> = Vec::new();
    let mut take = |key: &str, top: f32, step: f32| {
        for (rank, &next) in table().get(key).into_iter().flatten().enumerate() {
            if found.iter().all(|(known, _)| *known != next) {
                found.push((next, step.mul_add(-(rank as f32), top)));
            }
        }
    };
    if context.sentence_start || context.previous.is_empty() {
        take("^", 1.2, 0.1);
    } else {
        let previous = normalised(&context.previous);
        let before = normalised(&context.before_previous);
        take(&format!("{before} {previous}"), 2.4, 0.15);
        take(&previous, 1.6, 0.1);
    }
    found
}

/// The words likely after `context`, as spelled, with a strength up to 3.
pub(super) fn followers(engine: &Engine, context: &Context) -> Vec<(String, f32)> {
    let mut found: Vec<(String, f32)> = engine
        .user
        .followers(context, context.day)
        .into_iter()
        .map(|(text, strength)| (text.to_owned(), strength))
        .collect();
    if engine.lexicons.iter().any(|list| list.is_language("en")) {
        for (text, strength) in from_table(context) {
            if engine.user.is_blocked(text) {
                continue;
            }
            match found.iter_mut().find(|(known, _)| known == text) {
                Some((_, known)) => *known = (*known + 0.5 * strength).max(strength),
                None => found.push((text.to_owned(), strength)),
            }
        }
    }
    found.sort_by(|a, b| b.1.total_cmp(&a.1));
    found
}

/// How strongly `next` belongs after `previous`, 0 when it does not.
pub(super) fn bond(engine: &Engine, previous: &str, next: &str, day: u32) -> f32 {
    let previous = normalised(previous);
    let own = engine.user.bond(&previous, next, day);
    let english = engine.lexicons.iter().any(|list| list.is_language("en"));
    let list = table().get(&*previous).filter(|_| english);
    let rank = list.and_then(|list| list.iter().position(|&known| known == next));
    own.max(rank.map_or(0.0, |rank| 0.1_f32.mul_add(-(rank as f32), 1.6)))
}

/// The `limit` most usual words of a list.
fn frequent(lexicon: &Lexicon, limit: usize) -> Vec<String> {
    let trie = lexicon.trie();
    // A word waits behind every node that could still hold a more usual one.
    let mut waiting: BinaryHeap<(u8, bool, Node)> = BinaryHeap::new();
    waiting.push((trie.best(trie.root()), false, trie.root()));
    let mut found = Vec::new();
    for _ in 0..4000 {
        let Some((frequency, word, node)) = waiting.pop() else {
            break;
        };
        if word {
            let text = trie.words(node).into_iter().next();
            found.extend(text.filter(|word| !word.offensive).map(|word| word.text));
            if found.len() >= limit {
                break;
            }
            continue;
        }
        if trie.is_end(node) {
            if let Some(best) = trie.words(node).first() {
                waiting.push((best.frequency.min(frequency), true, node));
            }
        }
        trie.children(node, |_, child, best| waiting.push((best, false, child)));
    }
    found
}

/// The words to offer before a letter of the next one is typed.
pub fn predict(engine: &Engine, context: &Context, limit: usize) -> Vec<Candidate> {
    let mut found: Vec<Candidate> = followers(engine, context)
        .into_iter()
        .take(limit)
        .map(|(text, score)| Candidate {
            text,
            kind: Kind::Next,
            score,
        })
        .collect();
    if let Some(lexicon) = engine.lexicons.first().filter(|_| found.len() < limit) {
        let previous = normalised(&context.previous);
        for (rank, text) in frequent(lexicon, limit * 2 + 1).into_iter().enumerate() {
            let known = found.iter().any(|c| c.text == text);
            if found.len() < limit
                && !known
                && normalised(&text) != previous
                && !engine.user.is_blocked(&text)
            {
                found.push(Candidate {
                    text,
                    kind: Kind::Next,
                    score: (rank as f32).mul_add(-0.01, 0.1),
                });
            }
        }
    }
    found
}
