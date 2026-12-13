"""Exercise the guest shortcut on an idle Portal Debug desktop (python -X utf8)."""
import argparse
import time
import xml.etree.ElementTree as ET

from app_compat import PACKAGE, Session, desktop_ui, desktop_visibility, device_lock


def controls(session):
    raw = desktop_ui(session)
    if not desktop_visibility(raw)['visible']:
        raise RuntimeError('Open the Debug desktop and dismiss the veil first')
    tree = ET.fromstring(raw[raw.index('<?xml'):raw.index('</hierarchy>') + len('</hierarchy>')])
    return {node.get('content-desc') for node in tree.iter('node')
            if node.get('package') == PACKAGE}


def check(session):
    menu, keyboard = 'Close Portal menu', 'Close keyboard'
    initial = controls(session)
    if {menu, keyboard} & initial:
        raise RuntimeError('Start with the capsule closed')
    for page, expected in [('menu', menu), ('keyboard', keyboard), ('menu', menu), ('menu', menu)]:
        if session.run('portal-menu ' + page).returncode:
            raise RuntimeError('Guest shortcut failed')
        time.sleep(1)
        active = controls(session) & {menu, keyboard}
        if active != {expected}:
            raise AssertionError(f'Expected {expected}, found {active}')
        print(f'portal-menu {page} -> {expected}')
    session.adb('shell', 'input keyevent BACK', check=True)
    time.sleep(1)
    if controls(session) & {menu, keyboard}:
        raise AssertionError('One Back should close the menu')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--serial', required=True)
    args = parser.parse_args()
    with device_lock(args.serial):
        check(Session.connect(args.serial))
