# Portal user guide

Portal runs Linux directly on a supported ARM64 Android device. Debian 13 with KDE Plasma is the default. Supported Snapdragon devices also offer Arch Linux and Omarchy. You can use Portal without root, a remote server or a second computer.

## Before installing

- Use an ARM64 Android tablet running Android 8 or newer. Development and hardware validation currently focus on the OnePlus Pad 3.
- Check the storage estimate in setup and leave room for applications and updates.
- You can use touch or connect a keyboard and mouse. Omarchy requires an external keyboard with shortcuts enabled in Android Accessibility.
- Treat builds from `main` as development software. Back up anything important inside the Linux guest.

## First launch

Keep Portal open while it prepares your workspace. The setup screen reports each stage and can export diagnostics if provisioning fails. Portal asks for notification permission so it can tell you when it has to stay open to finish. Closing Android's activity during extraction or package installation can delay completion, but setup stages are designed to resume safely.

**Pause** stops the download and the installers until you tap **Resume**, also after closing Portal in between. **Cancel** erases what was downloaded, after asking, and takes you back to the choices, or to the workspace you came from. Both go away for the last moments, when the desktop starts for the first time. Without a keyboard attached, setup also shows once where to find [Portal's own](#the-portal-keyboard).

Choose your appearance and interface size. On **Choose your desktop**, tap a system to see its options. Tap the screenshot to enlarge it, then tap again or press Back to close it. The previews were captured on a tablet. Wallpapers, apps and keyboard layouts can vary.

After installation, swipe up to enter your workspace. Debian starts KDE Plasma 6 on Wayland. If Plasma fails during early startup, Portal records the failure and opens a recovery session instead of silently switching the normal desktop to X11.

## Updates and optional apps

Portal's return screen, and the veil you can recall over the running desktop, show what is waiting:

- **Updates** covers Portal itself, its graphics driver layer, and the workspace's Debian or Arch packages. ChatGPT and Claude updates arrive with the workspace's package updates. Tap the capsule to see the list, then **Update**. The first time Portal updates itself, Android asks you to let Portal install apps; after that, Android asks to install the new version and closes Portal to finish. Nothing appears when everything is current.
- The round gear button next to **Workspaces** opens **Workspace settings** for the open workspace. **Apps** there lists your installed apps (see [Linux apps as Android apps](#linux-apps-as-android-apps)). **Get more apps** has the optional apps from setup, such as Steam (on Omarchy, which installs the rest from its own menu, it is just **Set up Steam**). Add or remove any of them at any time; installs carry on beside the running desktop. **General** renames the Linux user (see [Diagnostics and recovery](#diagnostics-and-recovery)) and, on Arch, sets up the AUR. On Arch, **Shell** switches the desktop shell.

Portal 2.4.x predates the updater, so install the current version once by hand from the [latest release](https://github.com/Retrorerr/Portal/releases/latest). Later versions arrive in the app.

## Workspaces

Each workspace has its own Linux install, home folder, apps and desktop settings. Anyone with access to Portal can open any workspace or see its preview. All workspaces share Portal's Android permissions. Your original install is the **Main** workspace. Only one workspace runs at a time.

- Open **Workspaces** on the veil to see each one as it was last left. Save your work, then tap a workspace and confirm the switch. If you cancel the logout in a Linux app, Portal keeps the current workspace open.
- To make one, tap **+ New**, type a name and tap **Create workspace**. Portal closes the running desktop, restarts and opens setup for the new workspace. Choose the system and apps before starting the download. Your other workspaces stay as they are.
- Until its setup finishes, the workspace shows **Not set up yet**; tapping it carries on with the setup. On its setup screen, **Back to …** deletes the unfinished workspace and returns to the one you came from.
- Tap a workspace's name to rename it.
- To delete a workspace, touch and hold it, then tap **Delete** in the strip under the workspaces. Its apps, files, settings and snapshots are removed for good. Any workspace can be deleted, Main included; Portal's own settings stay. Deleting the one that is open closes it and switches to the workspace you used most recently. Deleting your only workspace starts setup from the beginning.
- If a workspace can't start, Portal says so and lists your other workspaces. Tap one to open it, or **Try again**. The workspace and its files stay as they are.
- **When Portal starts** chooses whether Portal opens the last workspace used or always the same one.
- On **Choose your desktop**, you can also select [Arch Linux](#arch-linux-workspaces) or [Omarchy](#omarchy-workspaces). Both are experimental and require a Snapdragon device with an Adreno GPU. Arch lets you start with a terminal or choose a desktop and apps. Omarchy comes with its own Hyprland setup.

## Snapshots and backups

Both are in **Workspace settings → Backups** (the gear button on the veil).

**Snapshots** let a workspace go back to how it was. They hold its system, apps and settings, not your files, and stay on this device.

- Portal takes one a few minutes after the desktop starts, then once a day, and before it updates the system or changes the shell. A new one takes up only what changed since the last, and old ones are deleted by themselves. **Automatic snapshots** turns all this off.
- **If the desktop stops starting, Portal repairs it.** It tries once more, then goes back to the last snapshot by itself. The veil tells you when that happened. **Undo** there puts everything back as it was.
- To go back yourself, tap a snapshot, then **Go back**. Apps you added since are gone and your files stay as they are. Turn on **Settings too** to bring back the settings of your apps and desktop as well. Portal takes a snapshot of the present first, so you can change your mind for a week.
- **Take one now** makes one that stays until you delete it: tap it, then **Delete**.
- The recovery screen lists the snapshots too, under **Go back to a snapshot**.
- What an app keeps in large folders, such as games in Steam, is not in a snapshot. Going back leaves it as it is.

**A backup file** is the whole workspace in one file, your files included. Use it to move to another device, or to be safe if this one breaks.

- **Back up** asks where to save it: on the device, a USB drive or a cloud app. You can keep working in the meantime.
- **Restore** makes a new workspace from such a file and opens it. The others stay as they are. On a new device, tap **Restore a backup** on Portal's first screen.
- Anyone who has the file can read everything in it, including passwords your apps saved. It is an ordinary `.tar.zst` archive, so a computer can open it as well.

## The Portal keyboard

Open it with **Keyboard** in Portal's controls, or switch on **Use Portal keyboard** in Portal settings to have it open by itself in text fields.

**Typing**

- Mistakes are corrected when you press Space or a full stop. Press Backspace right after to get back what you typed; that word is then left alone. **Correct mistakes** sets how eager it is.
- Tap a word above the keys to use it. The one in quotes is what you typed: tap it to keep a new word as it is. Touch and hold a word or a command to stop it being offered.
- Glide from letter to letter to write a whole word.
- Flick a key down, or hold it, for the small symbol on it. Hold a letter for its accents.
- Slide along the space bar to move the cursor. Slide left from Backspace to mark whole words, and lift to delete them.
- Two spaces make a full stop. Tap Shift twice for capitals only.
- Passwords, addresses and code are never corrected or learned.
- It adapts to the app in front. In a terminal it offers commands, in lower case: those you have used (mistyped ones are left out), then the programs you have, and after `sudo` or `git` what usually follows. `-` and `/` sit beside the space bar. In a code editor it offers names that are already in the text.

**The desktop's keys**

- Esc, Tab, Ctrl, Alt, Super and the arrows sit above the letters. Tap a modifier to use it for the next key, tap it twice to lock it, or hold it while you press another key. The letters then show what common shortcuts do.
- **Fn** has F1–F12, navigation and system keys, **?123** symbols, and **789** there a number pad.
- Where no text field has focus, as in a game, letters are ordinary keys that repeat while you hold them.

**Buttons above the keys**

- They hold the clipboard's history, emoji with search, cursor and editing keys, undo, your own snippets, and the keyboard's shape. Tap **…** to see them while words are shown.
- The clipboard keeps text copied in Linux or Android until Portal closes. Pin what you want to keep.

**Shape and place**

- Drag the strip at the top to move it. Flick it down to shrink the keyboard to a small button, and tap that to bring it back. **✕** closes it.
- It also shrinks by itself when no text field is selected any more. If you opened it without one, as for a game, it stays.
- At the bottom of the screen it makes room for itself: Linux windows end above it. Switch this off with **Make room in windows**.
- On a phone held upright it can lean to the left or right hand. On a wide screen it can also split for two thumbs.

**Languages**

- It follows Android's languages. The globe key switches between them, and words of all of them are recognised.
- Word lists come from the Android Open Source Project. Portal downloads the ones for your languages once, after setup, when a desktop first opens.
- What it learns from your typing stays on this device. See or remove words under **Words it knows from you**.

Text fields get text rather than key presses, so every language works whatever keyboard layout your desktop is set to. Shortcuts use US key positions.

## Linux apps as Android apps

A Linux app can have its own icon on your home screen and its own card among Android's recent apps.

- Open **Workspace settings → Apps** (the gear button on the veil) and tap **Add** beside an app. Android asks you to confirm the icon. Touch and hold the icon to remove it again, as with any other.
- Tap its icon to open it alone on the whole screen, without the desktop's panels. Apps without an icon open as ordinary windows in Portal, also for links and files from other Android apps. If Linux is not running, the app's icon waits on the screen while it starts.
- It is the same app as on the desktop, with the same windows, tabs and logins. Open Portal to see it there again.
- Swipe its card away to close it. An app with unsaved work stays open and asks first; Portal tells you, and you answer on its desktop.
- Swiping Portal's own card away ends Linux, and with it all of these apps.
- Only one of them can be live at a time, because they share one Linux desktop. In split screen, the other one shows its last picture until you touch it.
- An icon belongs to the workspace it was added from. If another workspace is open, Portal asks before it switches.

Portal can also open what other Android apps hand over, with the app your workspace uses for it:

- **Web links.** In **Workspace settings → Apps**, tap **Turn on** at the top of the list and choose Portal as the browser. Links then open as a new tab in Linux's default browser. **Change** opens Android's list of default apps, where you can pick another browser again.
- **Email addresses and files.** Choose Portal when Android asks what to open them with. A file is copied to the Linux Downloads folder first, so changes you save stay in that copy.

Which Linux app is used is set in Linux, in System Settings → Default Applications on Plasma.

## Portal as the Home app (experimental)

Portal can take the place of Android's launcher, so the Home button opens your Linux desktop.

- Open the floating pill, tap **Portal settings**, turn on **Use as Home app** and confirm it in Android. Tap **Restart** there to finish: until then the running desktop stays in the recent apps.
- Your Android apps appear in the desktop's app menu. Press Home or swipe up to come back from one. Apps in a work profile are not listed.
- Uninstalling one from the Linux menu opens Android's own question, and removes the app for real. An app that came with your device opens its Android page instead.
- **Match wallpaper** gives Android's home screen the desktop's wallpaper, also after you switch workspaces. Turning it off brings your own picture back where Android lets Portal keep a copy. It can't bring back a live wallpaper, and says so before you turn it on.
- To go back, turn **Use as Home app** off and, if Portal asks, tap **Restart**. The desktop opens again as an ordinary app, without your open Linux apps, and Home opens Android's launcher. If you choose another Home app in Android's settings instead, Portal keeps opening and closing like a Home screen until it restarts.
- If the desktop closes, Portal shows your Android apps and a button to open it again.

This is new and has not been tried on many devices. If something goes wrong, turn it off and report it on GitHub with **Report** in the floating pill.

## Transferring files

Tap the tab at the screen edge to open Portal's labelled controls. Its icon
suggests the keyboard when a text field is focused, game options while Steam
or a game is running, and Files during a transfer. The bubbles open Report,
Files, Apps, the desktop keyboard, or Game settings. Report, Files and Apps open
on the veil.
The controller toggle appears while a game is running.

The desktop keyboard writes into Linux text fields and doubles as a real
keyboard for shortcuts and games. See [The Portal keyboard](#the-portal-keyboard).

Drag the tab to move it. It coasts briefly, settles against the nearest edge,
and remembers its position. It becomes quieter while you use the desktop.
Its frosted surfaces follow the windows underneath, with the same glass
treatment as the veil.
**Ctrl+Alt+P** opens the veil directly; accessibility tools can use
**Open Portal controls**. **Escape**, **Back**, or a tap outside
closes the utility menu. With the desktop keyboard open, Escape reaches Linux
and Back closes the keyboard.

Open **Portal settings** from the pill to change **Hide cursor** or **Android
screen timeout**. Both are on by default. Android handles the idle timeout, and
an app that requests to keep the display awake can hold it on. Turn the timeout
off in Portal settings to keep the display on whenever Portal is visible.

**Touch pointer** turns the screen into a touchpad, which makes small buttons
and window edges easier to hit. It is on from the start when you first set up
Portal on a phone, folding phones included, and off on a tablet. Change it in
Portal settings; it takes effect at once, and Portal remembers it. Drag
one finger anywhere to move the mouse pointer. Tap to click, tap twice to
double-click, and tap with two fingers to right-click. Two fingers scroll, and
pinching zooms in apps that support it. To move a window or select text, tap,
then touch again and drag. The pointer is precise under a slow finger and goes
far with a quick one, and a page you flick glides on until you touch the screen
again. Portal's own controls, a mouse and a pen work as before. With Touch
pointer off, touches act where your finger is.

<a id="external-display"></a>

**External display** in Portal settings appears when a monitor is connected
and shows the running Plasma desktop on it, resized to fit. It uses Android's
multi-display support and needs no Shizuku or screen capture permission. Connect
a monitor or a wireless display that Android offers to apps as a separate
screen, then choose its name. Choose **Built-in screen** to move the desktop
back.

The first time you choose a monitor, Portal asks for the Android permissions
the desktop works better with there, one short step each, with an animation of
what it does:

- **Controls over other apps** (Android's **Display over other apps**) keeps
  Portal's floating controls on the tablet or phone over any app.
- **Accessibility service** (Portal in Android's **Accessibility** settings,
  Android 14 and later) keeps the tablet or phone working by touch while the
  desktop has the mouse and keyboard.

**Allow** or **Turn on** opens Android's page; find Portal there, switch it on
and come back, and the step ticks itself off. **Not now** skips a step, and
Portal doesn't ask again until the permission has been on: switch **Floating
controls** on, or tap **Turn on** next to **Accessibility service is off**, in
Portal settings to do it later. If
Android greys out the Accessibility switch for a Portal installed outside an
app store, the step points to App info, where ⋮ › **Allow restricted
settings** unlocks it. Back, or a tap outside the step, cancels and leaves the
desktop where it is.

Once the desktop is on the monitor, the tablet's or phone's screen becomes a
touchpad for it. The gestures and the buttons' names show the first time only. Move the pointer with
one finger, tap to click, tap with two fingers to right-click, and scroll with
two fingers. When a text field on the desktop has focus, the on-screen keyboard
opens over the touchpad. The small buttons in the top corner are
**Keyboard**, **Controller**, **Portal** for Portal's menu, and **Return**,
which brings the desktop back. A connected mouse or touchpad and keyboard go to the desktop as
soon as the touchpad appears, and again each time you come back to Portal.
**Release** (or Ctrl+Alt) hands them back to Android, which then shows its own
pointer on the touchpad, and **Use mouse** sends them to the desktop again.

**Controller** turns the screen into a game controller for the desktop. The
screen turns sideways and shows a full controller, sized for your thumbs on any
screen. Each stick moves to wherever your thumb lands on its half of the screen
and follows it; tap and then hold a stick to click it (L3 or R3). A thumb
between two face buttons presses both. **Touchpad** at the top, or Back, brings
the touchpad back, and the button beside it opens Game settings, where **Size**
makes the controls smaller, or bigger where the screen has room for them.

Leave Portal and the desktop stays on the monitor while the tablet or phone
runs Android. A round **Use mouse** button slides in from the edge facing the
monitor; tap it to send the mouse, touchpad and keyboard to the monitor. The
Portal notification's **Control desktop** does the same from anywhere. With no
mouse or touchpad connected, the button is **Touchpad** and brings the touchpad
back. A connected touchpad supports tap-to-click, double tap, tap-and-drag,
two-finger right click and scrolling that glides on after a flick, and
two-finger pinch in apps that support it on the GPU renderer. If Android won't
let Portal show the desktop on a monitor this way, Portal moves its whole window
there instead, and the tablet goes straight back to Android with the button.

With the accessibility service on, the touchpad follows Android's own touchpad
settings (speed, tap-to-click, scroll direction), and Android's arrow on the
tablet hides until you hand control back. Without it, the desktop keeps the
mouse only while Portal is on screen: touching the tablet outside Portal, or
leaving Portal, hands control back to Android. So when it is off, **Use mouse**
and **Control desktop** say so first, even if you skipped the step when you
chose the monitor: **Turn on** opens Android's page, and **Not now** (or **Use
mouse** again) goes ahead without it. Force-stopping Portal in Android's
settings switches the service off.

To hand control back to Android, tap Ctrl+Alt on its own or tap **Release**
with a finger; the first few times, the button shows those keys beside it. The
cursor stays on the monitor however far you push it, and clicks of the mouse or
touchpad never release it. **Return**, next to **Release** while you control
the desktop, and **Return to tablet** (on a phone, **Return to phone**) in the
notification move the desktop back. **Side facing the monitor** puts the button
on that side of the tablet.

**Floating controls** keeps the button over other Android apps. It needs
Android's **Display over other apps** permission; switching it on asks for the
permission first if it is missing. With it off, the button closes after each
release and comes back when the desktop moves or when you tap Portal's app
icon or notification.

**Use Portal keyboard** (off by default) shows the desktop keyboard wherever
Android's keyboard would otherwise appear. It opens when you tap a text field,
shrinks to its small button when no field is selected, returns with the next one,
and stays away while a hardware keyboard is connected. Android's keyboard is not shown while this is
on. The **Keyboard** page beside it holds
[everything else about it](#the-portal-keyboard).

Linux sound plays as ordinary Android media, so the tablet's own sound effects
and tuning (Dolby and the like) and equalizer apps apply to it, and Portal
appears in per-app volume controls on tablets that have them. While nothing
audible is playing, Portal keeps no Android audio stream running; a Bluetooth
headset shared with a phone is free to switch. **Low-latency audio** (off by
default) trades those effects for a shorter delay, which some games and music
tools want.

Press **Ctrl+Alt+P** on a keyboard to open the Portal screen.

New installs put a **Portal on GitHub** link and a short note on the Linux
desktop. You can delete both. Plasma's **Folder View** layout shows them; the
**Desktop** layout hides Desktop files.

Swipe up or activate the bottom veil affordance to return to the desktop.
Tap outside an expanded Apps or Files card to collapse it. The veil's idle
motion pauses while either card is open.

A quiet **Your desktop is running** notification keeps the Linux session active
when Portal is in the background. Tap it to return. Logging out or closing
Portal ends the session and removes the notification.

While Portal is in the background, notifications from Linux apps appear on
Android too. Turn them off under **Linux apps** in Android's notification
settings for Portal. Music and videos playing in Linux get Android's media
controls: the lock screen, quick settings and headset buttons work, and
unplugging headphones pauses playback.

Open **Files**, beside **Apps**:

- **Add files** opens Android's file picker. Choose one file or a batch to copy
  into Linux **Downloads**.
- From any Android app, share files, a link or text to **Portal**. Files are
  copied into **Downloads** while you stay in that app, a link opens in the
  Linux browser, and other text is ready to paste.
- **Save files** opens a compact desktop file chooser, starting in Downloads.
  Select files, then choose **Save to Android**. Android asks where to save
  them. A batch uses Android's destination-folder picker; Android restricts
  some destinations, including the top-level Downloads folder. Save a single
  file to choose Downloads through the normal save dialog.
- You can also drag files from a compatible Android app onto the open Files
  window. Bringing an external drag into Portal opens Files automatically.

Files lists up to 200 entries per page. A directory change may restart the list. If an editor replaces a selected file, refresh the folder and select it again before exporting. Use Dolphin for folders over 100,000 entries.

Transfers continue when you lift the veil or switch apps. Open **Details** for
individual progress, cancellation, and retry. Copies never remove the originals
or replace an existing Linux file; duplicate names receive a number. An
interrupted transfer must be retried. If Android has withdrawn access to its
source, choose that file again.

Files and batches are supported; put a folder in a ZIP archive before copying
it. No All files access permission or permanent shared folder is needed.

### Keeping the desktop open

Android and tablet makers close apps in the background to save memory and
battery, and that ends the desktop with everything open in it. Portal does what
it can by itself:

- If your Linux apps together use more memory than the tablet allows one app in
  the background, Portal compresses the largest idle ones 5 to 15 seconds after
  you leave. They are paused, with everything in them kept, and go on where they
  were after you return. When there is much to bring back, Portal's mark covers
  the desktop for a moment, and the apps you used last come back first. Apps
  that work or download are only paused when that is not enough. Smaller apps
  and the desktop itself keep running.
- When the tablet runs short of memory, Portal compresses every large idle app,
  so that your Android apps have room. A paused app cannot notify you.
- After 10 minutes, or sooner when memory is low, compressed apps move from
  memory to the tablet's storage. That needs a few gigabytes of free space, and
  they are gone if the tablet restarts. Storage wears out with what is written
  to it, so Portal writes at most a sixteenth of its size in a day: 16 GB on a
  256 GB tablet. That is a full rewrite 23 times a year at most, and even simple
  storage is made for hundreds.
- Portal's notification says how much memory the desktop uses, and when
  compressed apps move to storage or how much did.
- Music and videos keep playing. Pausing them lets the tablet sleep.

**Portal settings → Portal memory management** shows what Portal, Android and
its apps take of the tablet's memory. It also has a switch for compressing apps
and one for using storage. With storage off, compressed apps stay in memory.
With compressing off, all apps keep running, and Android closes a large desktop
sooner.

Three settings help more:

- **Allow Portal in the background.** The Portal screen shows this step until
  it is done, and **Portal settings → Portal memory management** opens the right
  page. On OnePlus, Oppo and Realme turn on **Allow background activity** under
  **Battery usage**. On Xiaomi also turn on **Autostart**, and on Samsung keep
  Portal out of **Sleeping apps**.
- **Disable child process restrictions**, the other step on the Portal screen,
  on Android 14 and later. Android 12 and 13 have the limit but no switch for
  it.
- **Work while locked** in Portal settings. Without it the tablet
  sleeps soon after it is locked, and downloads, builds and timers wait until
  it wakes. It uses more battery. Linux apps that ask the system not to sleep
  get this by themselves while they need it.

If Android closed the desktop anyway, the Portal screen says why the next time
you open it and offers to reopen the apps you had open. Work you had not saved
is back only in apps that recover it themselves. A game that uses several
gigabytes of graphics memory can still get the desktop closed.

## Installing software

**Discover**, KDE's app store, is the easiest way: it installs Debian packages and Flatpak apps from Flathub, and shows updates for both. Portal installs a Flatpak GPU driver during setup on supported devices. Flatpak compatibility depends on the runtime and kernel. See the isolation limits below before installing unfamiliar apps.

Under the hood Portal uses Debian's standard package manager. You are the `desktop` user and `sudo` works without a password (the account has none), so ordinary Debian instructions apply as written:

```bash
sudo apt update
sudo apt install wget
```

Search available packages with `apt search <name>`. Graphical applications appear in Plasma's launcher after installation. `wget`, `curl`, the `ffmpeg` command line and CJK fonts (`fonts-noto-cjk`) are part of a fresh install; existing installs can add them with `apt`.

Third-party repositories and `.deb` files work too, for example `sudo apt install ./package-arm64.deb` or a vendor's APT repository. Only arm64 packages run.

Portal keeps its own KWin and Xwayland builds pinned so a package upgrade cannot replace them with stock Debian ones; everything else upgrades normally.

### Arch Linux workspaces

An Arch workspace is Arch Linux ARM with the usual tools. `sudo` works without a password, and Arch instructions apply as written:

```bash
sudo pacman -Syu htop
yay -S cbonsai
```

- **Choose a desktop.** Select KDE, Hyprland or Terminal during setup. KDE starts with Plasma and also offers Caelestia, Noctalia and NextKde. Hyprland starts with Vanilla and also offers native Caelestia, DMS, Illogical Impulse, Ambxst and Noctalia. Tap **Edit** below the preview to choose apps and fonts. **AUR tools** adds `base-devel`, `git` and `yay`.
- **Terminal only.** Choose **Terminal** to start Bash in Foot with pacman and sudo. No desktop or guest compositor is installed. Tap the terminal to open the on-screen keyboard. Press Android **Back** to hide it. The prompt stays above a docked keyboard. Use `sudo pacman -Syu` before installing packages manually.
- **Add a desktop later.** Save your work and open **Workspace settings → Shell**. Portal installs any missing packages and restarts the session. Switching keeps existing packages and configuration. To keep KWin and Plasma out of a workspace, start with Terminal or Hyprland and leave KDE uninstalled. NextKde takes about three minutes to build on its first install.
- **Caelestia (Hyprland).** Tap the Arch logo at the top left or press **Super + Space** for the launcher. **Super + Return** opens a terminal. The KDE version of Caelestia is a separate port.
- **Vanilla Hyprland.** Tap **Apps** on Waybar or press **Super + Space** for the app grid. Tap a number to switch workspaces. **Super + Return** opens a terminal, **Super + E** opens files, **Super + V** toggles floating and **Super + Q** closes the focused window. Add your own settings in `~/.config/portal-hypr/vanilla/user.lua`. Switching away and back keeps your edits.
- **Updates.** Portal checks for Arch updates in the background and lists them under **Updates**. **Update** closes your desktop, runs one full `pacman -Syu` and opens your desktop again. `sudo pacman -Syu` in Konsole works just as well. Avoid `pacman -Sy` on its own: refreshing the package lists without upgrading leaves a partial upgrade that can break the next install.
- **The AUR.** Use `yay -S <package>`, or `git clone https://aur.archlinux.org/<package>.git`, then `makepkg -si` in that folder for a PKGBUILD that lists a dependency yay cannot find. Packages for `aarch64` and `any` install as usual. One that lists only `x86_64` is refused until you accept yay's architecture question or use `makepkg -siA`. The x86 programs in it then run (see [x86 programs](#x86-programs)), but a package that downloads its files only for `x86_64` still can't be built. Use the program's AppImage or archive instead.
- **Portal's packages.** KWin, Mesa and Xwayland come from Portal's own `[portal]` repository, which `/etc/pacman.conf` lists first so that Arch's builds never replace them. Keep it first. When installed, Portal's KWin requires a specific Qt version. When Arch Linux ARM moves to a new Qt, pacman refuses the upgrade with a message like `breaks dependency 'qt6-base=6.12.1' required by kwin` until Portal publishes a KWin for the new Qt. Nothing is broken meanwhile: Portal holds the update back and offers it once it can install. Don't force it with `--overwrite`, and don't remove `kwin`.
- **Interrupted updates.** If pacman is stopped part-way (Android closed Portal, or the desktop restarted), Portal removes pacman's leftover lock the next time the desktop starts. An interrupted **Update** shows as **Finish the last update** and repairs the half-installed packages. For one you ran in Konsole, run `sudo pacman -Syu` again.
- **Fonts.** For Chinese, Japanese and Korean text, install `noto-fonts-cjk`.

### Omarchy workspaces

An Omarchy workspace (experimental) is [Omarchy](https://omarchy.org) as it installs on an ARM laptop: its own system, home folder and package database, with Omarchy's Hyprland desktop, apps, themes, menus and keybindings. Select **Omarchy** on **Choose your desktop**. It needs a Snapdragon (Adreno) GPU and about 8 GB of free space.

- **Using it.** Connect an external keyboard and enable **Portal** in Android **Accessibility** for shortcuts. You can open Accessibility directly from the keyboard notice in setup. **Super+Space** opens the Omarchy menu, **Super+Return** a terminal and **Super+K** lists the shortcuts.
- **Updates.** Omarchy updates itself: run `omarchy update` (or **Update** in the Omarchy menu). Portal's **Updates** list doesn't include Omarchy's packages. Release channels (`omarchy-channel-set stable|rc|edge`) and Omarchy's migrations work as on a laptop. If an update brings a Hyprland that this Portal can't draw yet, Portal starts the last one that worked and goes back to the updated one once it runs. Your updates stay installed. Hyprland desktops on Arch do the same.
- **What Android does instead.** Android boots the device, so the workspace has no kernel, boot loader or disk encryption. `omarchy update` skips its snapshot step, as Portal [takes its own](#snapshots-and-backups). Android also owns Wi-Fi, Bluetooth, power, the firewall and the lock screen, so Omarchy's controls for them have nothing to manage. `sudo` works without a password.
- **Graphics.** Hyprland draws through Portal's GPU path. Portal keeps its Snapdragon graphics driver in `/usr/local/lib/portal`, outside pacman, so Omarchy's own packages stay as Omarchy ships them.

### Portable applications

Use **Open With → Open with Portal** in Dolphin, or run
`portal-run /path/to/application` in a terminal. Arguments, including paths
with spaces, are passed through to the application.

- Type 2 AppImages extract into a reusable cache without requiring FUSE.
  Mark the downloaded file executable first. Each updated image gets its
  own cache; a failed extraction can be retried. Started by name in a
  terminal, an AppImage unpacks itself again each time, so a large one
  opens faster with `portal-run`.
- Native Linux bundles keep their own libraries and Qt plugins. x86
  programs need no launcher, see below.
- Java archives use the installed Java runtime. `.NET` DLLs require the
  application's matching `dotnet` runtime.
- Windows `.exe` and `.msi` files use Wine when installed. Otherwise, an
  installed Proton for ARM64 can run them through Portal's Steam integration.
  Install the large runtime through Steam's Tools library first. Standalone
  applications share a separate prefix under
  `~/.local/share/portal/windows`; game prefixes are preserved.
  `STEAM_COMPAT_DATA_PATH` selects a different Proton prefix and
  `PORTAL_PROTON` selects a particular installed Proton. An explicit
  `WINEPREFIX` is used with Wine; Proton uses its own compatibility-data path.

App compatibility depends on the application's architecture, dependencies
and required kernel features. Extraction or a successful launch alone does
not verify graphics, input or every application feature. See the
[compatibility coverage](app-compatibility.md) for tested paths and limits.

### x86 programs

Linux programs built for Intel and AMD computers run in every workspace. Start
them like any other program: from a terminal, a script, the app menu or another
program. Portal passes them to Box64, which it brings itself. Steam isn't
needed.

- **Libraries.** Portal uses the workspace's own ARM libraries where it can.
  When a program is linked to an x86 library that is missing, Portal downloads
  it from Debian the first time and keeps it in
  `~/.local/share/portal/x86-libraries`. You can delete that folder; missing
  libraries are downloaded again. Without a connection the program ends with a
  message that names the library.
- **Speed.** x86 programs start slower and use more battery than ARM ones.
  Choose the ARM64 (`aarch64`) download when there is one.
- **32-bit programs.** These work too, but are less tested. Fully static ones
  don't run, which includes 32-bit Go programs.
- **What doesn't run.** Kernel modules, virtual machines, debuggers that attach
  to x86 programs, and programs with anti-cheat or some copy protection. A
  program can also use a library function that Box64 doesn't know yet.
- **Debian packages.** To install an `amd64` package with apt, allow them once
  with `sudo dpkg --add-architecture amd64 && sudo apt update`. If the program
  also comes as an AppImage or archive, that is simpler.

### Clipboard and workspace changes

In **Portal settings**, **Copy from Android** and **Copy to Android** control sharing of text and pictures separately for each workspace. Both start enabled. Portal skips Android clips flagged as sensitive and uses Files for document transfers. An app can omit the sensitive flag, so disable sharing before copying confidential text.

Save documents and finish installations before switching. Portal asks Plasma to log out and keeps the desktop accessible for save prompts. Cancel a prompt to stay in the current workspace. After an unexpected end, reopen your applications to check their recovery options. **Review saved files** opens Files. Unsaved work depends on each application's recovery support.

If Arch reports a locked package database, let any installation finish. If Android interrupted an installation and the lock persists, restart Android and reopen the workspace before retrying. Portal leaves same-boot locks in place.

### Network and clock

Portal follows Android network and time zone changes. Its managed resolver uses the active network's DNS servers and has no public fallback when offline. A custom resolver file is preserved. Applications using their own DNS or Android's Private DNS may resolve names differently.

### Firefox

Portal ships Mozilla's own Firefox from Mozilla's APT repository, so the launcher shows a single Firefox. Installs set up before 2.6 keep Debian's Firefox ESR installed, hidden from the menu, as a fallback; the `firefox-beta`, `firefox-devedition` and `firefox-nightly` channels install from the same repository. Portal applies the settings it needs for Android (GPU compositing on) to every Firefox under `/usr/lib`, at each launch and again after every `apt`/`dpkg` run, so a new install or upgrade needs nothing extra. **System Settings → Default Applications** chooses the default browser.

Portal preserves explicit browser preferences in `prefs.js` and `user.js`. To disable the managed `user.js` block for one profile, create an empty file named `.portal-no-prefs` in its profile directory and restart the workspace. Firefox's installation-wide defaults still apply where you haven't set a value.

### Isolation and permissions

Install only apps you trust. Linux apps share Portal's Android permissions. Guest user accounts, workspaces and browser or Flatpak sandboxes rely on compatibility features and provide less separation than independent Android apps. The bubblewrap wrapper refuses to run the command if the backend is missing or its session probe failed. A successful probe checks the tested operation only. Diagnostics include the probe result.

Docker and Podman containers don't run: Android doesn't give apps the kernel features they need. Databases, web servers, SSH and other services installed from the distribution do run, and `sudo systemctl start` and `enable` manage them. If a port below 1024 is refused, use a higher one.

## Display and input

Display size, refresh rate, rotation, and density come from Android. Plasma receives a logical desktop size and scale suitable for the attached screen. You can adjust the result under **System Settings → Display & Monitor**.

On the OnePlus Pad 3, OxygenOS drops the screen to 50 Hz after a few seconds without touch input, even while video plays. 60 fps video then stutters and drops frames, in Portal and in Android's own browsers alike. Portal cannot override this; touching the screen restores the full rate until the next idle period.

On Snapdragon (Adreno) devices, Linux apps decode video in hardware through Android's own decoders. Firefox, Chromium, mpv, Celluloid, VLC, Haruna, GStreamer apps such as Videos, and Flatpak apps with GPU access use it without any setup, for H.264, HEVC, VP9 and AV1 where the device supports them. Apps can also encode H.264, HEVC and VP9 in hardware through VA-API (for example `ffmpeg -c:v h264_vaapi`). Portal sets mpv's `hwdec=auto-safe` in `/etc/mpv/mpv.conf`; delete that file's first line to keep your own edits. Portal downloads the small driver during setup, or in the background on the first launch after an update; until it arrives, and on other GPUs, video decodes in software as before. To turn hardware decoding off, write `off` to Portal's `files/hw-video-decode` file and restart Portal.

Android may intercept desktop shortcuts before they reach Linux. If keys such as `Ctrl+C`, `Ctrl+V`, or `Alt+Tab` do not arrive in Plasma, enable Portal under **Android Settings → Accessibility → Downloaded apps**. The service forwards physical key events and does not inspect window content.

For a physical keyboard without function keys, open Portal's **Settings → Physical function keys** and choose **Right Ctrl**, **Right Alt** or **Left Alt**. Hold it with `1` through `0`, `-` or `=` to send F1 through F12; the other modifier keys combine as usual, so Shift+F5, Ctrl+F5 or Alt+F4 work. With **Right Ctrl**, Alt+F4 is Right Ctrl + Alt + `4`, and Left Ctrl still does every Ctrl shortcut. Choose **Right Ctrl** if you need Alt with F keys: some keyboards, the OnePlus Pad 3 keyboard included, cannot send a number key while both Alt keys are held, so an Alt layer key cannot give Alt+F4 there. While you hold the key, a strip at the bottom of the desktop shows F1–F12 with the number key for each and lights the one the desktop gets; it disappears when you let go. The chosen key does nothing else while it is selected, so pick the one you can spare. The setting works with or without Portal's accessibility service.

Keys that control the tablet itself (volume, mute, screen and keyboard brightness, power) always stay with Android, whether or not Portal's accessibility service is on.

When no external keyboard, mouse, or touchpad is connected, Portal can present Plasma in tablet mode and allow Android's software keyboard. Attaching desktop input, or switching on **Touch pointer**, switches the session back to desktop behaviour.

To type Chinese, Japanese or another language that needs an input method on a physical keyboard, install one in Linux and select it. For Pinyin with Fcitx 5 on Debian: run `sudo apt install fcitx5 fcitx5-chinese-addons`, open **System Settings → Keyboard → Virtual Keyboard**, choose **Fcitx 5** and apply, then add **Pinyin** in Fcitx 5's own configuration. `Ctrl+Space` switches between English and Chinese. **IBus Wayland** on the same page works the same way. While another input method is selected, tapping a text field no longer opens Android's keyboard by itself; choose **Portal Virtual Keyboard** there to get that back.

## Games

Pick Steam during setup or add it later from **Apps** (see above). Windows games run through Proton; Portal prefers **Proton Experimental (ARM64)** when it is installed. If no ARM64 Proton is installed yet, starting a Windows game opens Steam's install dialog for **Proton 11.0 (ARM64)**.

Open **Game settings** from the Portal pill. The pill expands into the settings
screen; **Back** returns to its menu. Settings are available before
launching a game, and the controller toggle appears in the menu while a game runs:

- **On-screen controller**: show it, set its opacity and size, and edit the layout. It works like the controller the touchpad shows with the desktop on a monitor: its controls are sized for your thumbs and fit any phone or tablet held either way, and **Size** shrinks all of them, or grows them as far as the screen has room (a phone's controller fills it at 100%). A stick's base follows your thumb a little, and tapping and then holding a stick clicks it (L3 or R3). A touch beside the controls goes to the desktop. In the layout editor, drag a control to move it, or tap it to resize or hide it. A layout can be shared by every game or kept for one game. The controller steps aside while a physical controller is connected unless you ask for it. With the desktop on a monitor, the controller is the tablet's or phone's whole screen instead (see above), and only its size can be changed.
- **Game settings**: the video memory Windows games are told the GPU has and a **Frame-rate cap** for steadier pacing and less heat. These can also be kept per game, and apply the next time the game starts.

Games and browser pages that lock the mouse pointer get Android pointer capture, so mouse look works with a physical mouse.

## Printing

Linux apps have one printer, **Android**. Printing to it opens Android's own print screen, which knows your printers and asks for copies, colour and paper; it can also save the document as a PDF. If another app covers Portal, a notification brings you back to the document. A CUPS that you install and start in Linux takes over from this printer.

## Camera and microphone

Linux apps see the tablet's cameras as ordinary video devices and its microphone as the default PipeWire source, so Firefox video calls, `ffmpeg` or `pw-record` work as on a desktop. Android asks for camera or microphone permission the first time an app opens one, and the device is released when the app stops using it.

## Android storage

Grant **All files access** only if you want the Linux guest to work with shared Android files. Fully close and reopen Portal after granting permission, then type `/android` into Dolphin's address bar or run `ls /android` in a terminal. Android downloads are in `/android/Download`, and photos taken on the device are in `/android/DCIM`. Drag the folder to Dolphin's Places sidebar to keep a shortcut. Removing the shortcut leaves your files in place. Editing a file under `/android` changes the original. **Add files** in Portal's Files panel makes a separate copy in Linux without requiring broad storage access.

### USB drives and SD cards

With **All files access** granted, a USB drive or SD card you plug in shows up in Dolphin and other file managers under its own name, and in a terminal under `/run/media/`. No restart is needed. Eject it in the file manager before pulling it out: that writes everything to the drive and hides it from Linux. To remove it safely from Android too, use Android's own drive notification. Portal can use drives in the formats Android supports, usually FAT32 and exFAT.

Uninstalling Portal removes that private storage. Export important files before uninstalling, changing signing keys, or moving between incompatible builds.

## Reporting problems and compatibility

Open the floating pill and tap **Report**, or use **Report this on GitHub** on the recovery and failed-setup screens. Portal never uploads anything itself: it opens a GitHub issue form in your browser, and nothing is sent until you post it. Posting needs a free GitHub account. Without one, use **Copy details** and send them any way you like.

- **Report a bug** fills in the bug form. Add the shortest steps that reliably cause the problem, and whether the install is fresh or upgraded.
- **Share what works** fills in the compatibility form. Choose how setup, graphics, video, sound, input and games behaved. Reports from devices that work well are wanted too.

The device details are shown before you continue: Portal version, device model, chipset, Android and kernel versions, memory, GPU, renderer, guest engine, driver versions and the video codecs the chip has in hardware. They contain no serial numbers, account names or logs.

## Battery and system resources

Plasma and `upower -d` show the Android battery. On devices that hide the battery from Linux, Portal supplies `/sys/class/power_supply/BAT0` and `AC` for tools that read Linux power supplies directly. Run `sensors` to see available temperatures and battery voltage.

For scripts, read these snapshots. Portal refreshes them on battery broadcasts and every 30 seconds while the device is awake.

- `cat /run/portal/battery` shows the charge, plug source, battery status, health, cycle count, temperature in °C, voltage in V and power in W when available. Signed current readings use Android's documented µA units. `charge_uah` is remaining charge in µAh and `energy_nwh` is remaining energy in nWh. The current and average are separate samples. Some phones report inconsistent current units. Portal does not guess a conversion or infer battery wear from charge percentage.
- `cat /run/portal/android-system` shows Android's power saver, idle and interactive flags, memory pressure and thermal readings. Thermal status runs from 0 (none) to 6 (shutdown). Thermal headroom is a ratio where 1 means severe throttling.

Missing counters are omitted. UPower can show zero for unknown power or energy. The GPU activity figure tracks Portal's renderer. Android may restrict access to device-wide disk and GPU counters.

`free`, htop and System Monitor show the whole Android device's RAM and swap, since Portal shares Android's kernel. The swap is Android's compressed memory for every app, not only Portal's.

## Diagnostics and recovery

Portal signs in to Linux as the user `desktop` unless you rename it. To rename it, open **Workspace settings → General → Linux user** (the gear button on the veil). Portal renames the login, its group, the display name and the home folder, then restarts the desktop; your files move with it. Renaming the user in System Settings → Users instead has no effect: the next time Portal starts, it puts back the name it signs in with, keeping the home folder and every file. Changing only the full name there is fine.

Use Portal's diagnostics export before reinstalling, through **Save logs** in **Report** or **Export diagnostics** on the recovery screen. The zip is saved to `Download/Portal` and holds the device details, Portal's host logs, setup state and guest state directory. Unrelated personal files are not included, and binary files are left out.

Reports are meant to be posted publicly, so Portal removes file paths, web addresses (other than its own download sources), email addresses, IP and MAC addresses from the logs where it can spot them. Apps can print anything, though, so look the logs over before attaching them.

## Android process limits

Android 12 and newer can stop large child-process trees. If the entire desktop disappears under load, first check whether the device exposes **Disable child process restrictions** in Developer options. System-wide ADB changes should be a last resort and are intentionally not prescribed here because availability and side effects vary by Android build.
