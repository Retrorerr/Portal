import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

LAUNCHER = Path(__file__).resolve().parents[1] / 'assets/steam/portal-steam.sh'
PROTON_TOOL = LAUNCHER.parent / 'compat/portal-proton.sh'
BOX64_TOOL = LAUNCHER.parent / 'compat-box64/portal-box64.sh'


class SteamLauncherTests(unittest.TestCase):
    def launch(self, **overrides):
        with tempfile.TemporaryDirectory(prefix='portal-steam-launch-') as tmp:
            home = Path(tmp)
            runtime = home / 'Steam/steamrtarm64'
            runtime.mkdir(parents=True)
            client = runtime / 'steam'
            client.write_text('#!' + sys.executable + '\nimport os,json\nprint(json.dumps(dict(scale=os.environ.get("STEAM_FORCE_DESKTOPUI_SCALING"),args=__import__("sys").argv[1:])))\n')
            client.chmod(0o700)
            pidfile = home / '.steam/steam.pid'
            pidfile.parent.mkdir()
            pidfile.write_text('1234\n')
            env = {key: value for key, value in os.environ.items()
                   if key not in ('STEAM_FORCE_DESKTOPUI_SCALING', 'QT_SCALE_FACTOR', 'LD_PRELOAD')}
            env.update(HOME=tmp, PORTAL_STEAM_ROOT=str(home / 'Steam'), **overrides)
            result = subprocess.run(['sh', str(LAUNCHER), 'steam://test argument'], env=env,
                                    capture_output=True, text=True, timeout=15, check=True)
            settings = json.loads(result.stdout)
            settings['overlay_links'] = {
                name: (home / '.steam' / name).readlink().relative_to(home).as_posix()
                for name in ('bin', 'bin32', 'bin64')
            }
            settings['legacy_pid'] = (home / '.steampid').read_text()
            return settings

    def test_native_scaling_is_not_forced_from_a_qt_setting(self):
        for env in ({}, dict(QT_SCALE_FACTOR='2.625')):
            result = self.launch(**env)
            self.assertIsNone(result['scale'])
            self.assertEqual(result['args'], ['steam://test argument'])

    def test_explicit_steam_scaling_is_preserved(self):
        self.assertEqual(self.launch(STEAM_FORCE_DESKTOPUI_SCALING='1.5', QT_SCALE_FACTOR='3')['scale'], '1.5')

    def test_first_launch_sets_valve_overlay_paths(self):
        self.assertEqual(self.launch()['overlay_links'], {
            'bin': '.steam/bin32',
            'bin32': 'Steam/ubuntu12_32',
            'bin64': 'Steam/ubuntu12_64',
        })

    def test_forwarding_a_url_keeps_steams_pid(self):
        self.assertEqual(self.launch()['legacy_pid'], '1234\n')

    def test_programs_steam_opens_do_not_get_its_bundled_libraries(self):
        with tempfile.TemporaryDirectory(prefix='portal-steam-open-') as tmp:
            root = Path(tmp)
            gpu = root / 'gpu'
            (gpu / 'usr/lib').mkdir(parents=True)
            runtime = root / 'Steam/steamrtarm64'
            runtime.mkdir(parents=True)
            client = runtime / 'steam'
            # The prefix Steam puts in front of the commands it runs.
            client.write_text(
                '#!/bin/sh\n'
                'echo "client=$LD_LIBRARY_PATH"\n'
                'LD_LIBRARY_PATH="${SYSTEM_LD_LIBRARY_PATH-${LD_LIBRARY_PATH}}" PATH="${SYSTEM_PATH-${PATH}}" '
                "sh -c 'echo \"opened=$LD_LIBRARY_PATH\"; echo \"path=$PATH\"'\n"
            )
            client.chmod(0o700)
            clean = {key: value for key, value in os.environ.items()
                     if key not in ('LD_LIBRARY_PATH', 'LD_PRELOAD', 'SYSTEM_LD_LIBRARY_PATH', 'SYSTEM_PATH')}
            clean.update(HOME=tmp, PORTAL_STEAM_ROOT=str(root / 'Steam'))
            for overlay, inherited, expected in (
                (root / 'none', None, ''),
                (root / 'none', '/session/lib', '/session/lib'),
                (gpu, None, f'{gpu}/usr/lib'),
            ):
                env = dict(clean, PORTAL_GPU_OVERLAY=str(overlay))
                if inherited:
                    env['LD_LIBRARY_PATH'] = inherited
                result = subprocess.run(['sh', str(LAUNCHER)], env=env, capture_output=True,
                                        text=True, timeout=15, check=True)
                lines = dict(line.split('=', 1) for line in result.stdout.splitlines())
                self.assertIn(str(runtime), lines['client'].split(':'))
                self.assertEqual(lines['opened'], expected)
                self.assertEqual(lines['path'], clean['PATH'])

    def test_omarchy_gpu_overlay_is_exported_for_steam_proton_and_box64(self):
        with tempfile.TemporaryDirectory(prefix='portal-steam-gpu-') as tmp:
            root = Path(tmp)
            gpu = root / 'gpu'
            (gpu / 'usr/lib/dri').mkdir(parents=True)
            (gpu / 'usr/lib/gbm').mkdir(parents=True)
            (gpu / 'usr/share/glvnd/egl_vendor.d').mkdir(parents=True)
            icd_dir = gpu / 'usr/share/vulkan/icd.d'
            icd_dir.mkdir(parents=True)
            icd = icd_dir / 'freedreno_icd.aarch64.json'
            icd.write_text('{}\n')

            # 1) portal-steam.sh
            steam_root = root / 'Steam'
            runtime = steam_root / 'steamrtarm64'
            runtime.mkdir(parents=True)
            client = runtime / 'steam'
            client.write_text(
                '#!' + sys.executable + '\nimport os, json\n'
                'print(json.dumps({k: os.environ.get(k) for k in ("LD_LIBRARY_PATH","VK_DRIVER_FILES","LIBGL_DRIVERS_PATH","GBM_BACKENDS_PATH")}))\n'
            )
            client.chmod(0o700)
            base_env = {k: v for k, v in os.environ.items()
                        if k not in ('LD_LIBRARY_PATH', 'VK_DRIVER_FILES', 'LIBGL_DRIVERS_PATH', 'GBM_BACKENDS_PATH', 'LD_PRELOAD')}
            steam_env = dict(base_env, HOME=tmp, PORTAL_STEAM_ROOT=str(steam_root), PORTAL_GPU_OVERLAY=str(gpu))
            res = subprocess.run(['sh', str(LAUNCHER)], env=steam_env, capture_output=True, text=True, timeout=15, check=True)
            data = json.loads(res.stdout)
            self.assertIn(str(gpu / 'usr/lib'), data['LD_LIBRARY_PATH'].split(':'))
            self.assertEqual(data['VK_DRIVER_FILES'], str(icd))
            self.assertEqual(data['LIBGL_DRIVERS_PATH'], str(gpu / 'usr/lib/dri'))
            self.assertEqual(data['GBM_BACKENDS_PATH'], str(gpu / 'usr/lib/gbm'))

            # 2) portal-proton.sh strips steamrtarm64 yet retains GPU overlay
            proton = root / 'proton'
            proton.write_text(
                '#!' + sys.executable + '\nimport os, json\n'
                'print(json.dumps({k: os.environ.get(k) for k in ("LD_LIBRARY_PATH","VK_DRIVER_FILES","LIBGL_DRIVERS_PATH")}))\n'
            )
            proton.chmod(0o700)
            proton_env = dict(base_env, HOME=tmp, PORTAL_PROTON=str(proton), PORTAL_GPU_OVERLAY=str(gpu),
                              LD_LIBRARY_PATH=f'{runtime}:{runtime}/libs')
            res = subprocess.run(['sh', str(PROTON_TOOL), 'run', 'game.exe'], env=proton_env,
                                 capture_output=True, text=True, timeout=15, check=True)
            pdata = json.loads(res.stdout)
            self.assertEqual(pdata['LD_LIBRARY_PATH'], str(gpu / 'usr/lib'))
            self.assertEqual(pdata['VK_DRIVER_FILES'], str(icd))

            # 3) portal-box64.sh strips steamrtarm64 yet retains GPU overlay
            game = root / 'x86_game'
            game.write_bytes(b'\x7fELF' + bytes(14) + (0x3E).to_bytes(2, 'little'))
            box64 = root / 'box64'
            box64.write_text(
                '#!/bin/sh\nprintf "ld=%s\\nvk=%s\\n" "$LD_LIBRARY_PATH" "$VK_DRIVER_FILES"\n'
            )
            box64.chmod(0o700)
            box_env = dict(base_env, HOME=tmp, TMPDIR=tmp, SteamAppId='gpu-test',
                           PORTAL_BOX64=str(box64), PORTAL_GPU_OVERLAY=str(gpu),
                           LD_LIBRARY_PATH=f'{runtime}:{runtime}/libs')
            subprocess.run(['sh', str(BOX64_TOOL), 'run', '--', str(game)], env=box_env,
                           capture_output=True, text=True, timeout=15, check=True)
            lines = (root / 'portal-box64-gpu-test.log').read_text().splitlines()
            self.assertIn(f'ld={gpu / "usr/lib"}', lines)
            self.assertIn(f'vk={icd}', lines)


class SteamBox64OverlayTests(unittest.TestCase):
    def test_x86_game_loads_only_the_emulated_steam_renderer(self):
        with tempfile.TemporaryDirectory(prefix='portal-steam-overlay-') as tmp:
            root = Path(tmp)
            renderers = []
            # elf_kind reads the ELF magic and e_machine from the header.
            for architecture, machine in (('arm64', 0xB7), ('i386', 0x03), ('x86_64', 0x3E)):
                renderer = root / architecture / 'gameoverlayrenderer.so'
                renderer.parent.mkdir()
                renderer.write_bytes(b'\x7fELF' + bytes(14) + machine.to_bytes(2, 'little'))
                renderers.append(renderer)
            game = root / 'game'
            game.write_bytes(renderers[-1].read_bytes())
            shim = root / 'portal-shim.so'
            shim.write_bytes(renderers[0].read_bytes())
            box64 = root / 'box64'
            box64.write_text('#!/bin/sh\nprintf "native=%s\\nemulated=%s\\n" "$LD_PRELOAD" "$BOX64_LD_PRELOAD"\n')
            box64.chmod(0o700)
            env = dict(os.environ, PORTAL_BOX64=str(box64), TMPDIR=tmp, SteamAppId='overlay-test',
                       LD_PRELOAD=f'{renderers[0]}:{renderers[1]}:{renderers[2]}{shim}',
                       BOX64_LD_PRELOAD='extra.so')
            subprocess.run(['sh', str(BOX64_TOOL), 'run', '--', str(game)], env=env,
                           capture_output=True, text=True, timeout=15, check=True)
            output = (root / 'portal-box64-overlay-test.log').read_text().splitlines()
            self.assertIn(f'native={shim}', output)
            self.assertIn(f'emulated=extra.so:{renderers[-1]}', output)


class SteamRemovalShellSafetyTests(unittest.TestCase):
    def test_steam_remove_pkill_does_not_match_its_own_shell(self):
        source = (Path(__file__).resolve().parents[1] / 'src/android/guest/optional_apps.rs').read_text(encoding='utf-8')
        self.assertIn("pkill -f '/steamrtarm64/[s]team'", source)
        self.assertIn("pkill -9 -f '/steamrtarm64/[s]team'", source)
        self.assertNotIn("pkill -f '/steamrtarm64/steam'", source)

    def test_missing_proton_skips_popup_for_steam_d3ddriverquery_probe(self):
        with tempfile.TemporaryDirectory(prefix='portal-proton-probe-') as tmp:
            env = dict(os.environ, HOME=tmp, STEAM_COMPAT_CLIENT_INSTALL_PATH=tmp, PATH='/usr/bin:/bin')
            res = subprocess.run(
                ['sh', str(PROTON_TOOL), 'run', '/home/desktop/.local/share/Steam/bin/d3ddriverquery64.exe'],
                env=env, capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(res.returncode, 1)
            self.assertEqual(res.stderr, '')

    def test_proton_configures_dotnet_wx_steamos_and_clean_preloads(self):
        with tempfile.TemporaryDirectory(prefix='portal-proton-env-') as tmp:
            root = Path(tmp)
            proton = root / 'proton'
            proton.write_text(
                '#!' + sys.executable + '\nimport os, json\n'
                'keys = ("DOTNET_EnableWriteXorExecute", "COMPlus_EnableWriteXorExecute",'
                ' "DOTNET_ROOT", "DOTNET_BUNDLE_EXTRACT_BASE_DIR", "DOTNET_TOOLS_PATH",'
                ' "SteamOS", "STEAMOS", "SteamDeck", "LD_PRELOAD")\n'
                'print(json.dumps({k: os.environ.get(k) for k in keys}))\n'
            )
            proton.chmod(0o700)
            libs = {}
            for name in ('drmshim.so', 'portal-stackclean.so', 'portal-sdl-touchdrag.so',
                         'portal-steam-native.so', 'qt-anim-rate.so', 'qt-input-coalesce.so'):
                path = root / name
                path.write_bytes(b'\x7fELF')
                libs[name] = str(path)
            base_env = {k: v for k, v in os.environ.items()
                        if k not in ('DOTNET_EnableWriteXorExecute', 'COMPlus_EnableWriteXorExecute',
                                     'DOTNET_ROOT', 'DOTNET_BUNDLE_EXTRACT_BASE_DIR', 'DOTNET_TOOLS_PATH',
                                     'SteamOS', 'STEAMOS', 'SteamDeck', 'LD_PRELOAD')}

            # Default launch: W^X off, POSIX host DOTNET_* cleared, SteamOS=1 (no SteamDeck), desktop/client shims stripped
            env = dict(base_env, HOME=tmp, PORTAL_PROTON=str(proton),
                       DOTNET_ROOT='/usr/share/dotnet',
                       DOTNET_BUNDLE_EXTRACT_BASE_DIR='/home/desktop/.cache/dotnet_bundle_extract',
                       DOTNET_TOOLS_PATH='/home/desktop/.dotnet/tools',
                       LD_PRELOAD=':'.join(libs.values()))
            res = subprocess.run(['sh', str(PROTON_TOOL), 'run', 'game.exe'], env=env,
                                 capture_output=True, text=True, timeout=15, check=True)
            data = json.loads(res.stdout)
            self.assertEqual(data['DOTNET_EnableWriteXorExecute'], '0')
            self.assertEqual(data['COMPlus_EnableWriteXorExecute'], '0')
            self.assertIsNone(data['DOTNET_ROOT'])
            self.assertIsNone(data['DOTNET_BUNDLE_EXTRACT_BASE_DIR'])
            self.assertIsNone(data['DOTNET_TOOLS_PATH'])
            self.assertEqual(data['SteamOS'], '1')
            self.assertIsNone(data['SteamDeck'])
            preload_entries = (data['LD_PRELOAD'] or '').split(':')
            self.assertIn(libs['drmshim.so'], preload_entries)
            self.assertIn(libs['portal-stackclean.so'], preload_entries)
            for stripped in ('portal-sdl-touchdrag.so', 'portal-steam-native.so',
                             'qt-anim-rate.so', 'qt-input-coalesce.so'):
                self.assertNotIn(libs[stripped], preload_entries)

            # Explicit user overrides win (including Windows DOTNET_ROOT and STEAMOS=0)
            override_env = dict(base_env, HOME=tmp, PORTAL_PROTON=str(proton),
                                DOTNET_EnableWriteXorExecute='1',
                                COMPlus_EnableWriteXorExecute='1',
                                DOTNET_ROOT=r'C:\dotnet',
                                STEAMOS='0')
            res2 = subprocess.run(['sh', str(PROTON_TOOL), 'run', 'game.exe'], env=override_env,
                                  capture_output=True, text=True, timeout=15, check=True)
            data2 = json.loads(res2.stdout)
            self.assertEqual(data2['DOTNET_EnableWriteXorExecute'], '1')
            self.assertEqual(data2['COMPlus_EnableWriteXorExecute'], '1')
            self.assertEqual(data2['DOTNET_ROOT'], r'C:\dotnet')
            self.assertIsNone(data2['SteamOS'])
            self.assertEqual(data2['STEAMOS'], '0')

    def test_box64_strips_desktop_and_client_only_preloads(self):
        with tempfile.TemporaryDirectory(prefix='portal-box64-preload-') as tmp:
            root = Path(tmp)
            game = root / 'x86_game'
            game.write_bytes(b'\x7fELF' + bytes(14) + (0x3E).to_bytes(2, 'little'))
            keep = root / 'drmshim.so'
            keep.write_bytes(b'\x7fELF' + bytes(14) + (0xB7).to_bytes(2, 'little'))
            drop = root / 'portal-sdl-touchdrag.so'
            drop.write_bytes(b'\x7fELF' + bytes(14) + (0xB7).to_bytes(2, 'little'))
            qt = root / 'qt-anim-rate.so'
            qt.write_bytes(b'\x7fELF' + bytes(14) + (0xB7).to_bytes(2, 'little'))
            box64 = root / 'box64'
            box64.write_text('#!/bin/sh\nprintf "native=%s\\n" "$LD_PRELOAD"\n')
            box64.chmod(0o700)
            env = dict(os.environ, PORTAL_BOX64=str(box64), TMPDIR=tmp, SteamAppId='preload-test',
                       LD_PRELOAD=f'{keep}:{drop}:{qt}')
            subprocess.run(['sh', str(BOX64_TOOL), 'run', '--', str(game)], env=env,
                           capture_output=True, text=True, timeout=15, check=True)
            output = (root / 'portal-box64-preload-test.log').read_text().splitlines()
            self.assertIn(f'native={keep}', output)

    def test_box64_gives_a_launch_script_the_runtime_it_checks_for(self):
        with tempfile.TemporaryDirectory(prefix='portal-box64-runtime-') as tmp:
            root = Path(tmp)
            bwrap = root / 'bwrap'
            bwrap.write_text('#!/bin/sh\nwhile [ "$1" != -- ]; do\n'
                             '    [ "$1" != --ro-bind ] || cat "$2"\n    shift\ndone\nshift\nexec "$@"\n')
            bwrap.chmod(0o700)
            script = root / 'game.sh'
            script.write_text('#!/bin/sh\necho started\n')
            script.chmod(0o700)
            env = dict(os.environ, PATH=f'{root}:{os.environ["PATH"]}', TMPDIR=tmp, XDG_RUNTIME_DIR=tmp,
                       SteamAppId='runtime-test')
            soldier = '/steam/SteamLinuxRuntime_soldier/_v2-entry-point'
            # Steam names no runtime for a game already mapped to this tool.
            for layers, codename in (([], 'sniper'), ([soldier, '--verb=run', '--'], 'soldier')):
                subprocess.run(['sh', str(BOX64_TOOL), 'run', '--', *layers, str(script)], env=env,
                               capture_output=True, text=True, timeout=15, check=True)
                output = (root / 'portal-box64-runtime-test.log').read_text().splitlines()
                self.assertIn(f'VERSION_CODENAME={codename}', output)
                self.assertIn('started', output)

    def test_proton_syncs_wine_dpi_for_unscaled_xwayland_and_respects_overrides(self):
        with tempfile.TemporaryDirectory(prefix='portal-proton-dpi-') as tmp:
            root = Path(tmp)
            proton = root / 'proton'
            proton.write_text('#!/bin/sh\nexit 0\n')
            proton.chmod(0o700)
            bindir = root / 'bin'
            bindir.mkdir()

            def write_fake_hyprctl(force_zero, width, height, scale, transform):
                script = bindir / 'hyprctl'
                script.write_text(
                    f'#!/bin/sh\n'
                    f'if [ "$1" = "getoption" ]; then\n'
                    f'  printf "bool: {"true" if force_zero else "false"}\\nset: true\\n"\n'
                    f'elif [ "$1" = "monitors" ]; then\n'
                    f'  printf \'[{{"name":"ANLAND-1","width":{width},"height":{height},"scale":{scale},"transform":{transform},"focused":true,"disabled":false}}]\\n\'\n'
                    f'fi\n'
                )
                script.chmod(0o700)

            def make_prefix(name, initial_dpi=96):
                compat = root / name
                pfx = compat / 'pfx'
                pfx.mkdir(parents=True)
                (pfx / 'user.reg').write_text(
                    'WINE REGISTRY Version 2\n\n'
                    '[Software\\\\Wine\\\\Fonts] 1\n'
                    f'"LogPixels"=dword:{initial_dpi:08x}\n',
                    encoding='utf-8',
                )
                (pfx / 'system.reg').write_text(
                    'WINE REGISTRY Version 2\n\n'
                    '[System\\\\ControlSet001\\\\Hardware Profiles\\\\Current\\\\Software\\\\Fonts] 1\n'
                    f'"LogPixels"=dword:{initial_dpi:08x}\n',
                    encoding='utf-8',
                )
                return compat, pfx

            base_env = {k: v for k, v in os.environ.items()
                        if k not in ('PORTAL_WINE_DPI', 'HYPRLAND_INSTANCE_SIGNATURE', 'XDG_CONFIG_HOME')}
            base_env['HOME'] = tmp
            base_env['PORTAL_PROTON'] = str(proton)
            base_env['PATH'] = f'{bindir}:{os.environ.get("PATH", "/usr/bin:/bin")}'

            # 1) Hyprland Portrait (3392x2400 transform=1 -> 2400x3392, scale=3.2) -> 168 DPI (0xa8)
            compat, pfx = make_prefix('hypr-pfx')
            write_fake_hyprctl(True, 3392, 2400, 3.2, 1)
            env = dict(base_env, STEAM_COMPAT_DATA_PATH=str(compat), HYPRLAND_INSTANCE_SIGNATURE='sig')
            subprocess.run(['sh', str(PROTON_TOOL), 'waitforexitandrun', 'game.exe'],
                           env=env, capture_output=True, text=True, timeout=15, check=True)
            self.assertIn('"LogPixels"=dword:000000a8', (pfx / 'user.reg').read_text())
            self.assertIn('[Control Panel\\\\Desktop]', (pfx / 'user.reg').read_text())
            self.assertIn('"LogPixels"=dword:000000a8', (pfx / 'system.reg').read_text())
            self.assertEqual((pfx / '.portal-wine-dpi').read_text().strip(), '168')

            # 2) Rotate to Landscape (3392x2400 transform=0, scale=2.625) -> updates to 216 DPI (0xd8)
            write_fake_hyprctl(True, 3392, 2400, 2.625, 0)
            subprocess.run(['sh', str(PROTON_TOOL), 'waitforexitandrun', 'game.exe'],
                           env=env, capture_output=True, text=True, timeout=15, check=True)
            self.assertIn('"LogPixels"=dword:000000d8', (pfx / 'user.reg').read_text())
            self.assertEqual((pfx / '.portal-wine-dpi').read_text().strip(), '216')

            # 3) Compositor-scaled XWayland (force_zero_scaling=false) -> reverts to 96 DPI (0x60)
            write_fake_hyprctl(False, 3392, 2400, 2.625, 0)
            subprocess.run(['sh', str(PROTON_TOOL), 'waitforexitandrun', 'game.exe'],
                           env=env, capture_output=True, text=True, timeout=15, check=True)
            self.assertIn('"LogPixels"=dword:00000060', (pfx / 'user.reg').read_text())

            # 4) Manual winecfg change (e.g. 144 = 0x90) is preserved across auto sync
            write_fake_hyprctl(True, 3392, 2400, 2.625, 0)
            (pfx / 'user.reg').write_text(
                (pfx / 'user.reg').read_text().replace('dword:00000060', 'dword:00000090')
            )
            subprocess.run(['sh', str(PROTON_TOOL), 'waitforexitandrun', 'game.exe'],
                           env=env, capture_output=True, text=True, timeout=15, check=True)
            self.assertIn('"LogPixels"=dword:00000090', (pfx / 'user.reg').read_text())

            # 5) Explicit PORTAL_WINE_DPI=192 overrides manual value; PORTAL_WINE_DPI=off leaves alone
            subprocess.run(['sh', str(PROTON_TOOL), 'waitforexitandrun', 'game.exe'],
                           env=dict(env, PORTAL_WINE_DPI='192'), capture_output=True, text=True, timeout=15, check=True)
            self.assertIn('"LogPixels"=dword:000000c0', (pfx / 'user.reg').read_text())
            subprocess.run(['sh', str(PROTON_TOOL), 'waitforexitandrun', 'game.exe'],
                           env=dict(env, PORTAL_WINE_DPI='off'), capture_output=True, text=True, timeout=15, check=True)
            self.assertIn('"LogPixels"=dword:000000c0', (pfx / 'user.reg').read_text())

            # 6) KWin unscaled XWayland ([Xwayland] Scale=2.75 with 3392x2400 xrandr) -> 216 DPI
            kcompat, kpfx = make_prefix('kwin-pfx')
            cfg = root / 'kwin-cfg'
            cfg.mkdir()
            (cfg / 'kwinrc').write_text('[$Version]\nupdate_info=x\n\n[Xwayland]\nScale=2.75\n')
            xrandr = bindir / 'xrandr'
            xrandr.write_text('#!/bin/sh\nprintf "Screen 0: minimum 1 x 1, current 3392 x 2400, maximum 16384 x 16384\\n"\n')
            xrandr.chmod(0o700)
            kenv = dict(base_env, STEAM_COMPAT_DATA_PATH=str(kcompat), XDG_CONFIG_HOME=str(cfg))
            subprocess.run(['sh', str(PROTON_TOOL), 'waitforexitandrun', 'game.exe'],
                           env=kenv, capture_output=True, text=True, timeout=15, check=True)
            self.assertIn('"LogPixels"=dword:000000d8', (kpfx / 'user.reg').read_text())


if __name__ == '__main__':
    unittest.main()
