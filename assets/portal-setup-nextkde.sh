#!/bin/sh
# Idempotent Portal setup for NextKde (KOS Desktop Shell) on Arch Linux ARM
# workspaces. Builds and installs NextKde via kosctl (with spatial depth
# disabled and systemd skipped) if not already deployed, suppresses fcitx5
# autostart so Portal's IME bridge stays authoritative, configures KWin glass
# and Plasma wallpaper-only takeover, and activates NextKde in
# /var/lib/localdesktop/desktop-shell.

set -eu

SHELL_STATE=/var/lib/localdesktop/desktop-shell
DESKTOP_USER=desktop
if [ -r /var/lib/localdesktop/desktop-user ]; then
    configured_user=$(tr -d ' \t\r\n' < /var/lib/localdesktop/desktop-user 2>/dev/null || true)
    case "$configured_user" in
        ""|root|*[^a-z0-9_-]*) ;;
        *) DESKTOP_USER=$configured_user ;;
    esac
fi
DESKTOP_HOME="/home/$DESKTOP_USER"
KOS_SRC="$DESKTOP_HOME/.local/share/kos/src"
KOS_PLATFORM="$DESKTOP_HOME/.local/libexec/kos-platform"
KOS_DATA="$DESKTOP_HOME/.local/libexec/kos-data-service"
KOS_QML="$DESKTOP_HOME/.config/quickshell/kos/shell.qml"
KOS_REPO="https://github.com/NextKde/NextKde.git"
# Upstream changes several times a day: build the revision Portal was tested
# against, so every install gets the same shell and patch_glass_reblur_throttle
# still applies. Bump it deliberately.
KOS_REV=e53efc8ae2f982a2fb61287c0a43e34b4b5fbafd

rebuild=0
if [ "${1:-}" = "--rebuild" ]; then
    rebuild=1
fi

if [ ! -x /usr/bin/quickshell ] && [ ! -x /usr/bin/qs ]; then
    echo "portal-setup-nextkde: quickshell missing" >&2
    exit 1
fi

# Ensure quickshell/qs report root ownership even under PRoot fallback
# (tawcroot already reports 0:0 for /usr/**).
for bin in /usr/bin/quickshell /usr/bin/qs; do
    [ -e "$bin" ] && chown 0:0 "$bin" 2>/dev/null || true
done

mkdir -p "$DESKTOP_HOME/.config/autostart" \
         "$DESKTOP_HOME/.local/share/kos" \
         /var/lib/localdesktop

patch_glass_reblur_throttle() {
    glass_cpp="$KOS_SRC/kwin/glass/src/glass.cpp"
    [ -f "$glass_cpp" ] || return 1
    command -v python3 >/dev/null 2>&1 || return 1
    python3 - "$glass_cpp" <<'PY'
import pathlib, sys

p = pathlib.Path(sys.argv[1])
src = p.read_text(encoding="utf-8")
if "PORTAL_GLASS_REBLUR_THROTTLE" in src:
    print("already")
    raise SystemExit(0)

orig = src

if "#include <QPointer>" not in src:
    if "#include <QMatrix4x4>\n" not in src:
        print("skipped")
        raise SystemExit(1)
    src = src.replace("#include <QMatrix4x4>\n", "#include <QMatrix4x4>\n#include <QPointer>\n", 1)

render_data_target = "    bool backdropDirty = true;\n"
render_data_replacement = (
    "    bool backdropDirty = true;\n"
    "    // Pace continuous below-window re-blurs to ~20 Hz on tiled GPUs,\n"
    "    // matching KWin's Dual Kawase blur throttling, with a settle repaint\n"
    "    // so the resting backdrop is exact once scrolling stops.\n"
    "    QElapsedTimer lastReblurTime;\n"
    "    std::unique_ptr<QTimer> settleTimer;\n"
    "    Region deferredDirty;\n"
)
if render_data_target not in src:
    print("skipped")
    raise SystemExit(1)
src = src.replace(render_data_target, render_data_replacement, 1)

rect_changed_target = (
    "    const bool rectChanged = data->captureRect != capture;\n"
    "    if (rectChanged) {\n"
    "        // A moved capture origin no longer aligns with the cached level pixels.\n"
    "        for (BlurChain &chain : data->chains) {\n"
    "            chain.valid = false;\n"
    "        }\n"
    "    }\n"
)
rect_changed_replacement = (
    "    const bool rectChanged = data->captureRect != capture;\n"
    "    if (freshCapture || rectChanged) {\n"
    "        data->deferredDirty = Region();\n"
    "        data->lastReblurTime.invalidate();\n"
    "    }\n"
    "    if (rectChanged) {\n"
    "        // A moved capture origin no longer aligns with the cached level pixels.\n"
    "        for (BlurChain &chain : data->chains) {\n"
    "            chain.valid = false;\n"
    "        }\n"
    "    }\n"
)
if rect_changed_target not in src:
    print("skipped")
    raise SystemExit(1)
src = src.replace(rect_changed_target, rect_changed_replacement, 1)

refresh_target = (
    "    const Region dirty = (freshCapture || rectChanged)\n"
    "        ? Region(Rect(capture))\n"
    "        : viewport.mapFromDeviceCoordinatesContained(deviceRegion) & Region(Rect(capture));\n"
    "\n"
    "    // The blurred image depends on the backdrop only. A surface repainting its\n"
    "    // own content still needs the composite below, but the cached chain result\n"
    "    // is already correct. When the backdrop flag is raised without any damage\n"
    "    // reaching the capture, keep the flag for the frame that carries it.\n"
    "    const bool backdropDirty = data->backdropDirty;\n"
    "    auto chainNeedsRefresh = [&](const BlurChain &chain) {\n"
    "        return !chain.valid || freshCapture || rectChanged\n"
    "            || (backdropDirty && !dirty.isEmpty());\n"
    "    };\n"
    "    const bool chainRefresh = std::any_of(\n"
    "        data->chains.begin(), data->chains.end(),\n"
    "        [&](const BlurChain &chain) { return chain.used && chainNeedsRefresh(chain); });\n"
    "    // The capture is level 0 for every chain and the direct source for a shape\n"
    "    // that asked for no blur, so it has to be refilled even when no chain runs\n"
    "    // (a window whose shapes are all sigma = 0 has no chains at all).\n"
    "    const bool captureNeedsRefresh =\n"
    "        freshCapture || rectChanged || (backdropDirty && !dirty.isEmpty());\n"
)
refresh_replacement = (
    "    Region dirty = (freshCapture || rectChanged)\n"
    "        ? Region(Rect(capture))\n"
    "        : viewport.mapFromDeviceCoordinatesContained(deviceRegion) & Region(Rect(capture));\n"
    "\n"
    "    // The blurred image depends on the backdrop only. A surface repainting its\n"
    "    // own content still needs the composite below, but the cached chain result\n"
    "    // is already correct. When the backdrop flag is raised without any damage\n"
    "    // reaching the capture, keep the flag for the frame that carries it.\n"
    "    const bool backdropDirty = data->backdropDirty;\n"
    "    const bool anyChainInvalid = std::any_of(\n"
    "        data->chains.begin(), data->chains.end(),\n"
    "        [](const BlurChain &chain) { return chain.used && !chain.valid; });\n"
    "    const bool mustRefreshNow = freshCapture || rectChanged || anyChainInvalid;\n"
    "    /* PORTAL_GLASS_REBLUR_THROTTLE */\n"
    "    constexpr qint64 kMinReblurIntervalMs = 50;\n"
    "    const bool cooldownActive = !mustRefreshNow\n"
    "        && backdropDirty && !dirty.isEmpty()\n"
    "        && data->lastReblurTime.isValid()\n"
    "        && data->lastReblurTime.elapsed() < kMinReblurIntervalMs;\n"
    "    if (cooldownActive) {\n"
    "        data->deferredDirty += dirty;\n"
    "        const qint64 remaining = std::max<qint64>(\n"
    "            1, kMinReblurIntervalMs - data->lastReblurTime.elapsed());\n"
    "        if (!data->settleTimer) {\n"
    "            data->settleTimer = std::make_unique<QTimer>();\n"
    "            data->settleTimer->setSingleShot(true);\n"
    "            QPointer<EffectWindow> weakWin(w);\n"
    "            connect(data->settleTimer.get(), &QTimer::timeout, this, [weakWin]() {\n"
    "                if (weakWin) {\n"
    "                    weakWin->addRepaintFull();\n"
    "                }\n"
    "            });\n"
    "        }\n"
    "        if (!data->settleTimer->isActive()) {\n"
    "            data->settleTimer->start(static_cast<int>(remaining));\n"
    "        }\n"
    "    } else if (!data->deferredDirty.isEmpty()) {\n"
    "        dirty = (dirty + data->deferredDirty) & Region(Rect(capture));\n"
    "    }\n"
    "    const bool effectiveBackdropDirty = backdropDirty && !cooldownActive;\n"
    "    auto chainNeedsRefresh = [&](const BlurChain &chain) {\n"
    "        return !chain.valid || freshCapture || rectChanged\n"
    "            || (effectiveBackdropDirty && !dirty.isEmpty());\n"
    "    };\n"
    "    const bool chainRefresh = std::any_of(\n"
    "        data->chains.begin(), data->chains.end(),\n"
    "        [&](const BlurChain &chain) { return chain.used && chainNeedsRefresh(chain); });\n"
    "    // The capture is level 0 for every chain and the direct source for a shape\n"
    "    // that asked for no blur, so it has to be refilled even when no chain runs\n"
    "    // (a window whose shapes are all sigma = 0 has no chains at all).\n"
    "    const bool captureNeedsRefresh =\n"
    "        freshCapture || rectChanged || (effectiveBackdropDirty && !dirty.isEmpty());\n"
)
if refresh_target not in src:
    print("skipped")
    raise SystemExit(1)
src = src.replace(refresh_target, refresh_replacement, 1)

chain_skip_target = "            if (!chainFull && !(backdropDirty && !dirty.isEmpty())) {\n"
chain_skip_replacement = "            if (!chainFull && !(effectiveBackdropDirty && !dirty.isEmpty())) {\n"
if chain_skip_target not in src:
    print("skipped")
    raise SystemExit(1)
src = src.replace(chain_skip_target, chain_skip_replacement, 1)

finish_target = "        data->backdropDirty = false;\n"
finish_replacement = (
    "        data->backdropDirty = false;\n"
    "        data->deferredDirty = Region();\n"
    "        data->lastReblurTime.restart();\n"
    "        if (data->settleTimer) {\n"
    "            data->settleTimer->stop();\n"
    "        }\n"
)
if finish_target not in src:
    print("skipped")
    raise SystemExit(1)
src = src.replace(finish_target, finish_replacement, 1)

if src != orig:
    p.write_text(src, encoding="utf-8")
    print("patched")
PY
}

# Build and deploy NextKde as the desktop user if not already installed (or
# when --rebuild is explicitly requested). kosctl uses sudo only to copy the
# compiled KWin effects and decoration into /usr.
if [ "$rebuild" -eq 1 ] || [ ! -x "$KOS_PLATFORM" ] || [ ! -x "$KOS_DATA" ] || [ ! -f "$KOS_QML" ]; then
    if ! command -v git >/dev/null 2>&1 || ! command -v cmake >/dev/null 2>&1 || ! command -v ninja >/dev/null 2>&1 || ! command -v go >/dev/null 2>&1; then
        echo "portal-setup-nextkde: build tools (git, cmake, ninja, go) missing" >&2
        exit 1
    fi
    if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
        chown -R 1000:1000 "$DESKTOP_HOME/.local" 2>/dev/null || true
    fi
    echo "PORTAL_NEXTKDE_STAGE=cloning"
    if [ ! -d "$KOS_SRC/.git" ]; then
        rm -rf "$KOS_SRC"
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            git init -q "$KOS_SRC"
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            git -C "$KOS_SRC" remote add origin "$KOS_REPO"
    fi
    if [ "$(runuser -u "$DESKTOP_USER" -- git -C "$KOS_SRC" rev-parse HEAD 2>/dev/null || true)" != "$KOS_REV" ]; then
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            git -C "$KOS_SRC" fetch -q --depth 1 origin "$KOS_REV"
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            git -C "$KOS_SRC" checkout -q -f FETCH_HEAD
    elif [ "$rebuild" -eq 1 ]; then
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            git -C "$KOS_SRC" checkout -q -- kwin/glass/src/glass.cpp 2>/dev/null || true
    fi
    if ! command -v pkg-config >/dev/null 2>&1 && command -v pacman >/dev/null 2>&1; then
        pacman -S --noconfirm --needed pkgconf >/dev/null 2>&1 || true
    fi
    patch_glass_reblur_throttle >/dev/null 2>&1 || true
    echo "PORTAL_NEXTKDE_STAGE=building"
    # Pipe empty lines so any future Arch build dependency that upstream kosctl
    # installs via `pacman -S --needed --` (without --noconfirm) accepts [Y/n]
    # cleanly instead of failing on EOF in a non-interactive setup run.
    runuser -u "$DESKTOP_USER" -- env \
        HOME="$DESKTOP_HOME" \
        USER="$DESKTOP_USER" \
        LOGNAME="$DESKTOP_USER" \
        PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
        KOS_BUILD_SPATIAL=OFF \
        KOS_SKIP_SYSTEMD=1 \
        sh -c 'cd "$1" && yes "" | ./tools/kosctl install' -- "$KOS_SRC"
    # Remove intermediate CMake/Ninja build objects after install to keep
    # workspace storage lean while retaining the source checkout for updates.
    rm -rf "$KOS_SRC/.build"
elif [ -f "$KOS_SRC/kwin/glass/src/glass.cpp" ] && command -v cmake >/dev/null 2>&1 && command -v ninja >/dev/null 2>&1; then
    if [ "$(patch_glass_reblur_throttle 2>/dev/null || true)" = "patched" ]; then
        echo "PORTAL_NEXTKDE_STAGE=building"
        glass_build="$KOS_SRC/.build/kwin-glass"
        rm -rf "$glass_build"
        if runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            cmake -S "$KOS_SRC/kwin/glass" -B "$glass_build" -G Ninja \
                -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/usr \
            && runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
                cmake --build "$glass_build" --parallel "$(nproc)" \
            && cmake --install "$glass_build"; then
            rm -rf "$glass_build"
        else
            rm -rf "$glass_build"
        fi
    fi
fi

if [ ! -x "$KOS_PLATFORM" ] || [ ! -x "$KOS_DATA" ] || [ ! -f "$KOS_QML" ]; then
    echo "portal-setup-nextkde: NextKde binaries or QML missing after install" >&2
    exit 1
fi

echo "PORTAL_NEXTKDE_STAGE=configuring"

# Suppress fcitx5 XDG autostart: fcitx5 is installed for NextKde's input-panel
# module build, but Portal owns input methods via KWin's portal-ime-bridge and
# IBus. Leaving fcitx5 autostarted triggers a "Wayland Diagnose" notification
# on every login and competes with Android keyboard input.
cat > "$DESKTOP_HOME/.config/autostart/org.fcitx.Fcitx5.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Fcitx 5
Hidden=true
EOF
chmod 0644 "$DESKTOP_HOME/.config/autostart/org.fcitx.Fcitx5.desktop"

# Ensure KWin uses NextKde's Liquid Glass effect (mutually exclusive with
# stock KWin blur), KOS bridges, Plasma wallpaper-only takeover, and no splash.
kwinrc="$DESKTOP_HOME/.config/kwinrc"
plasmashellrc="$DESKTOP_HOME/.config/plasmashellrc"
ksplashrc="$DESKTOP_HOME/.config/ksplashrc"
if command -v kwriteconfig6 >/dev/null 2>&1; then
    kwriteconfig6 --file "$kwinrc" --group Plugins --key blurEnabled false
    kwriteconfig6 --file "$kwinrc" --group Plugins --key glassEnabled true
    kwriteconfig6 --file "$kwinrc" --group Plugins --key kos_bridgeEnabled true
    kwriteconfig6 --file "$kwinrc" --group Plugins --key kos_dock_window_animationEnabled true
    kwriteconfig6 --file "$kwinrc" --group Plugins --key kos_context_menu_inputEnabled true
    kwriteconfig6 --file "$plasmashellrc" --group Shell --key ShellPackage org.kos.desktop
    kwriteconfig6 --file "$ksplashrc" --group KSplash --key Engine none
fi

if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
    chown -R 1000:1000 \
        "$DESKTOP_HOME/.config/autostart/org.fcitx.Fcitx5.desktop" \
        "$kwinrc" "$plasmashellrc" "$ksplashrc" 2>/dev/null || true
    if command -v kbuildsycoca6 >/dev/null 2>&1 && command -v runuser >/dev/null 2>&1; then
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
    fi
fi

printf 'nextkde\n' > "$SHELL_STATE.tmp"
chmod 0644 "$SHELL_STATE.tmp"
mv -f "$SHELL_STATE.tmp" "$SHELL_STATE"
