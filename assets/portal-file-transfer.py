#!/usr/bin/python3
"""Portal's guest-side file boundary. Binary data never enters the JSON protocol."""

import base64
import ctypes
import errno
import json
import os
import re
import signal
import stat
import sys
import tempfile
import time
import uuid
from contextlib import contextmanager

CHUNK = 256 * 1024


def entry_id(path):
    return base64.urlsafe_b64encode(os.fsencode(path)).decode("ascii")


def version(info):
    return {"size": info.st_size, "modified": info.st_mtime_ns,
            "identity": f"{info.st_dev}:{info.st_ino}:{info.st_ctime_ns}"}


class Files:
    def __init__(self, home=None):
        self.home = os.path.realpath(home or os.path.expanduser("~"))

    def resolve(self, identifier):
        relative = os.fsdecode(base64.b64decode(identifier, altchars=b"-_", validate=True))
        if os.path.isabs(relative):
            raise ValueError("Choose a file inside your Linux home")
        path = os.path.realpath(os.path.join(self.home, relative))
        if os.path.commonpath((self.home, path)) != self.home:
            raise ValueError("This link points outside your Linux home")
        return path

    def directory(self, identifier):
        # Resolve in the guest, then walk without following further links. Pin
        # every ancestor so a concurrent rename cannot redirect a transfer.
        path = self.resolve(identifier)
        fd = os.open(self.home, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            relative = os.path.relpath(path, self.home)
            for part in (() if relative == "." else relative.split(os.sep)):
                child = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
                os.close(fd)
                fd = child
            return fd, os.path.relpath(path, self.home)
        except BaseException:
            os.close(fd)
            raise

    def defaults(self):
        download = os.path.join(self.home, "Downloads")
        # Read XDG's data format, never source a user-controlled shell file.
        try:
            with open(os.path.join(self.home, ".config/user-dirs.dirs")) as source:
                for line in source:
                    match = re.fullmatch(r'XDG_DOWNLOAD_DIR="([^"`\\]*)"\s*', line.strip())
                    if match:
                        candidate = match[1].replace("$HOME", self.home)
                        if "$" not in candidate:
                            download = candidate
        except OSError:
            pass
        for candidate in (download, os.path.join(self.home, "Downloads"), self.home):
            identifier = entry_id(os.path.relpath(candidate, self.home))
            try:
                self.resolve(identifier)
                os.makedirs(candidate, exist_ok=True)
                return {"home": entry_id("."), "downloads": identifier,
                        "label": "Home" if os.path.realpath(candidate) == self.home else os.path.basename(candidate)}
            except (ValueError, OSError):
                continue
        raise OSError("Your Linux home is unavailable")

    def snapshot(self, fd, relative, hidden):
        rows = []
        with os.scandir(fd) as scan:
            for item in scan:
                if item.name.startswith(".portal-transfer-") or (not hidden and item.name.startswith(".")):
                    continue
                try:
                    if item.is_symlink():
                        path = self.resolve(entry_id(os.path.join(relative, item.name)))
                        mode = os.stat(path).st_mode
                        if not (stat.S_ISDIR(mode) or stat.S_ISREG(mode)):
                            continue
                        directory = stat.S_ISDIR(mode)
                    else:
                        directory = item.is_dir(follow_symlinks=False)
                        if not directory and not item.is_file(follow_symlinks=False):
                            continue
                except (OSError, ValueError):
                    continue
                rows.append((not directory, item.name))
                if len(rows) > 100_000:
                    raise ValueError("This folder is too large to browse in Portal. Open it in Dolphin.")
        rows.sort(key=lambda row: (row[0], row[1].casefold(), row[1]))
        return rows

    def listing(self, request):
        # Every request runs in a fresh process. Keep one bounded, replaceable
        # names-only index in the workspace's private session runtime directory.
        hidden = bool(request.get("hidden"))
        cursor = request.get("cursor", "")
        runtime = os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"
        if not os.path.isdir(runtime):
            runtime = tempfile.gettempdir()
        index = os.path.join(runtime, f".portal-files-{os.getuid()}.index")
        fd, relative = self.directory(request.get("directory", entry_id(".")))
        try:
            def stamp():
                return [entry_id(self.home), entry_id(relative), hidden, version(os.fstat(fd))]

            key = stamp()
            stream = None
            if cursor:
                try:
                    token, offset = cursor.split(":")
                    stream = os.fdopen(os.open(index, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb")
                    if json.loads(stream.readline(65536)) != [token, key]:
                        raise ValueError("stale listing")
                    stream.seek(int(offset))
                except (ValueError, OSError, OverflowError):
                    if stream:
                        stream.close()
                    stream = None
            restart = bool(cursor and not stream)
            if not stream:
                rows = self.snapshot(fd, relative, hidden)
                token = uuid.uuid4().hex
                with tempfile.NamedTemporaryFile(dir=runtime, delete=False) as tmp:
                    try:
                        tmp.write(json.dumps([token, key]).encode() + b"\n")
                        start = tmp.tell()
                        for _, name in rows:
                            tmp.write(base64.b64encode(os.fsencode(name)) + b"\n")
                        tmp.flush()
                        os.replace(tmp.name, index)
                        stream = os.fdopen(os.dup(tmp.fileno()), "rb")
                        stream.seek(start)
                    finally:
                        try:
                            os.unlink(tmp.name)
                        except FileNotFoundError:
                            pass
            entries = []
            with stream:
                while len(entries) < 200:
                    line = stream.readline(1024)
                    if not line:
                        break
                    name = os.fsdecode(base64.b64decode(line.rstrip(), validate=True))
                    if name in ("", ".", "..") or "/" in name or "\0" in name:
                        raise ValueError("Refresh this folder")
                    child_id = entry_id(os.path.join(relative, name))
                    try:
                        info = os.stat(name, dir_fd=fd, follow_symlinks=False)
                        if stat.S_ISLNK(info.st_mode):
                            info = os.stat(self.resolve(child_id))
                        if not (stat.S_ISDIR(info.st_mode) or stat.S_ISREG(info.st_mode)):
                            continue
                    except (OSError, ValueError):
                        continue
                    entries.append({"id": child_id, "name": os.fsencode(name).decode("utf-8", "replace"),
                                    "directory": stat.S_ISDIR(info.st_mode), **version(info)})
                offset = stream.tell()
                more = bool(stream.read(1))
            if stamp() != key:
                raise ValueError("The folder changed while reading. Refresh Files.")
            return {"ok": True, "directory": entry_id(relative), "name": os.fsencode(relative).decode("utf-8", "replace"),
                    "parent": entry_id(os.path.dirname(relative) or "."), "restart": restart,
                    "entries": entries, "more": more, "cursor": f"{token}:{offset}" if more else ""}
        finally:
            os.close(fd)

    @contextmanager
    def open_regular(self, identifier):
        path = self.resolve(identifier)
        parent, _ = self.directory(entry_id(os.path.relpath(os.path.dirname(path), self.home)))
        try:
            fd = os.open(os.path.basename(path), os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=parent)
            with os.fdopen(fd, "rb") as source:
                info = os.fstat(source.fileno())
                if not stat.S_ISREG(info.st_mode):
                    raise ValueError("Only regular files can be transferred")
                yield source, info
        finally:
            os.close(parent)

    def cleanup(self, request):
        fd, _ = self.directory(request["directory"])
        try:
            try:
                os.unlink(temporary_name(request["job"]), dir_fd=fd)
            except FileNotFoundError:
                pass
            return {"ok": True}
        finally:
            os.close(fd)

    def file_info(self, request):
        with self.open_regular(request["entry"]) as (_, info):
            return {"ok": True, **version(info)}

    def export(self, request, target):
        with self.open_regular(request["entry"]) as (source, info):
            if any(request.get(k, value) != value for k, value in version(info).items()):
                raise ValueError("The Linux file changed since you selected it. Refresh Files and try again.")
            try:
                # Android opens a file that is being replaced without emptying
                # it. A longer old one would leave its end behind the new data.
                os.ftruncate(target.fileno(), 0)
            except (OSError, ValueError):
                pass  # a provider's pipe
            count = copy(source, target, info.st_size)
            after = os.fstat(source.fileno())
            if count != info.st_size or version(after) != version(info):
                raise ValueError("The Linux file changed while copying. Refresh Files and try again.")
        return {"ok": True, "size": info.st_size, "modified": info.st_mtime_ns}

    def import_file(self, request, source):
        fd, _ = self.directory(request["directory"])
        temporary = temporary_name(request["job"])
        created = False
        try:
            output_fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=fd)
            created = True
            with os.fdopen(output_fd, "wb") as target:
                expected = request.get("size", -1)
                count = copy(source, target, expected)
                if expected >= 0 and count != expected:
                    raise ValueError("The Android file ended before its reported size. Choose it again.")
                target.flush()
                os.fsync(target.fileno())
            if request.get("defer_publish", False):
                # Android checks the reliable-pipe status and closes its
                # provider descriptor before asking us to publish this file.
                created = False
                return {"ok": True, "staged": True}
            return finish_import(fd, temporary, request.get("name", "file"))
        finally:
            if created:
                try:
                    os.unlink(temporary, dir_fd=fd)
                except FileNotFoundError:
                    pass
            os.close(fd)

    def commit(self, request):
        fd, _ = self.directory(request["directory"])
        temporary = temporary_name(request["job"])
        try:
            info = os.stat(temporary, dir_fd=fd, follow_symlinks=False)
            if not stat.S_ISREG(info.st_mode):
                raise ValueError("This transfer is no longer available")
            return finish_import(fd, temporary, request.get("name", "file"))
        finally:
            try:
                os.unlink(temporary, dir_fd=fd)
            except FileNotFoundError:
                pass
            os.close(fd)


def finish_import(directory, temporary, name):
    stem, extension = os.path.splitext(safe_name(name))
    index = 0
    while True:
        suffix = f" ({index})" if index else ""
        budget = 240 - len((extension + suffix).encode("utf-8"))
        candidate = stem.encode("utf-8")[:budget].decode("utf-8", "ignore") + suffix + extension
        try:
            publish(directory, temporary, candidate)
            break
        except FileExistsError:
            index += 1
    os.fsync(directory)
    return {"ok": True, "name": candidate}


def temporary_name(job):
    return ".portal-transfer-" + str(uuid.UUID(job)) + ".part"


def safe_name(name):
    name = name.replace("/", "_").replace("\\", "_").replace("\0", "_")
    if name in ("", ".", ".."):
        name = "file"
    stem, extension = os.path.splitext(name)
    extension = extension.encode("utf-8")[:64].decode("utf-8", "ignore")
    stem = stem.encode("utf-8")[:240 - len(extension.encode("utf-8"))].decode("utf-8", "ignore")
    return stem + extension


def publish(directory, temporary, name):
    libc = ctypes.CDLL(None, use_errno=True)
    rename = getattr(libc, "renameat2", None)
    if rename is not None:
        if rename(directory, os.fsencode(temporary), directory, os.fsencode(name), 1) == 0:
            return
        error = ctypes.get_errno()
        if error not in (errno.ENOSYS, errno.EINVAL, errno.EOPNOTSUPP):
            raise OSError(error, os.strerror(error))
    # Both guest engines emulate hardlinks. This also publishes without
    # replacing an existing destination on older kernels.
    os.link(temporary, name, src_dir_fd=directory, dst_dir_fd=directory, follow_symlinks=False)
    os.unlink(temporary, dir_fd=directory)


def copy(source, target, total):
    count, last = 0, 0.0
    while True:
        data = source.read(CHUNK)
        if not data:
            break
        target.write(data)
        count += len(data)
        now = time.monotonic()
        if now - last >= 0.1:
            progress(count, total)
            last = now
    target.flush()
    progress(count, total)
    return count


def progress(count, total):
    print(json.dumps({"bytes": count, "total": total}), file=sys.stderr, flush=True)


def interrupted(_signal, _frame):
    raise InterruptedError("Transfer canceled")


def main():
    signal.signal(signal.SIGTERM, interrupted)
    request = json.loads(os.environ["PORTAL_FILE_REQUEST"])
    files = Files()
    action = request["action"]
    if action == "defaults":
        result = {"ok": True, **files.defaults()}
    elif action == "list":
        result = files.listing(request)
    elif action == "file_info":
        result = files.file_info(request)
    elif action == "import":
        result = files.import_file(request, sys.stdin.buffer)
    elif action == "commit":
        result = files.commit(request)
    elif action == "export":
        result = files.export(request, sys.stdout.buffer)
        print(json.dumps(result), file=sys.stderr, flush=True)
        return  # stdout belongs entirely to the binary stream.
    elif action == "cleanup":
        result = files.cleanup(request)
    else:
        raise ValueError("Unknown file operation")
    print(json.dumps(result, ensure_ascii=True), flush=True)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError) as error:
        print(json.dumps({"error": str(error)}, ensure_ascii=True), file=sys.stderr, flush=True)
        sys.exit(1)
