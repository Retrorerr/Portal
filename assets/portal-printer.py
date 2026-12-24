"""Android's printers, as the one printer of a Linux desktop that has no CUPS.

Every Linux app prints through libcups, which speaks IPP over HTTP to
/run/cups/cups.sock. This answers there as a printer that takes PDF, which is
what apps send, and hands each document to Android's own print screen. That
one knows the real printers, and asks for copies, colour and paper itself.
PostScript, from older apps and lpr, becomes PDF first where Ghostscript is.

A CUPS installed and started by the user takes the socket back.
"""

import http.server
import io
import locale
import os
import re
import shutil
import socket
import socketserver
import struct
import subprocess
import threading
import time


SOCKET = "/run/cups/cups.sock"
NAME = "Android"
URI = f"ipp://localhost/printers/{NAME}"
PIECE = 1 << 20
MAX_HEADER = 1 << 20
MAX_JOBS = 50

# Value tags, RFC 8010.
INTEGER, BOOLEAN, ENUM = 0x21, 0x22, 0x23
RESOLUTION, RANGE = 0x32, 0x33
TEXT, NAME_TAG, KEYWORD, URI_TAG = 0x41, 0x42, 0x44, 0x45
CHARSET, LANGUAGE, MIME = 0x47, 0x48, 0x49
COLLECTION, END_COLLECTION, MEMBER = 0x34, 0x37, 0x4A
OPERATION, JOB, END, PRINTER = 0x01, 0x02, 0x03, 0x04

OK, NOT_FOUND, BAD_REQUEST = 0x0000, 0x0406, 0x0400
BAD_FORMAT, UNSUPPORTED, UNAVAILABLE, TOO_LATE = 0x040A, 0x0501, 0x0502, 0x0404
COMPLETED, ABORTED, CANCELED, HELD, PENDING = 9, 8, 7, 4, 3

# In hundredths of a millimetre. Android's print screen has the final say.
MEDIA = {
    "iso_a4_210x297mm": (21000, 29700),
    "na_letter_8.5x11in": (21590, 27940),
    "na_legal_8.5x14in": (21590, 35560),
    "iso_a3_297x420mm": (29700, 42000),
    "iso_a5_148x210mm": (14800, 21000),
    "iso_a6_105x148mm": (10500, 14800),
    "na_index-4x6_4x6in": (10160, 15240),
}
MARGIN = 423
# The names of the same in a PPD, for apps that don't ask over IPP (Chromium).
PPD_NAMES = ("A4", "Letter", "Legal", "A3", "A5", "A6", "4x6")
GHOSTSCRIPT = ("gs", "-q", "-dSAFER", "-dBATCH", "-dNOPAUSE", "-sDEVICE=pdfwrite", "-sOutputFile=-", "-")
LETTER_COUNTRIES = ("US", "CA", "MX", "PH", "CL", "CO", "VE", "GT", "CR", "PA", "PR", "SV", "NI", "DO", "BO")


class Broken(Exception):
    """The request can't be read."""


def attribute(name, tag, *values):
    """One attribute. Several values follow the first without repeating its name."""
    out = b""
    for value in values:
        if tag == COLLECTION:
            out += struct.pack(">BH", tag, len(name)) + name.encode() + b"\0\0"
            for member, member_tag, member_value in value:
                out += struct.pack(">BHH", MEMBER, 0, len(member)) + member.encode()
                out += attribute("", member_tag, member_value)
            out += struct.pack(">BHH", END_COLLECTION, 0, 0)
        else:
            if tag in (INTEGER, ENUM):
                data = struct.pack(">i", value)
            elif tag == BOOLEAN:
                data = struct.pack(">B", value)
            elif tag == RANGE:
                data = struct.pack(">ii", *value)
            elif tag == RESOLUTION:
                data = struct.pack(">iiB", value, value, 3)
            else:
                data = str(value).encode()
            out += struct.pack(">BH", tag, len(name)) + name.encode() + struct.pack(">H", len(data)) + data
        name = ""
    return out


def parse(read):
    """The operation, its number and its plain attributes. Leaves `read` at the document."""
    head = read(8)
    if len(head) < 8:
        raise Broken
    _, operation, number = struct.unpack(">HHI", head)
    attributes, name, taken = {}, None, 0
    while True:
        tag = read(1)
        if not tag:
            raise Broken
        if tag[0] == END:
            return operation, number, attributes
        if tag[0] < 0x10:
            name = None
            continue
        parts = []
        for _ in range(2):
            size = read(2)
            if len(size) < 2:
                raise Broken
            size = struct.unpack(">H", size)[0]
            taken += size
            data = read(size)
            if len(data) < size or taken > MAX_HEADER:
                raise Broken
            parts.append(data)
        if parts[0]:
            name = parts[0].decode("utf-8", "replace")
        if name is None:
            raise Broken
        attributes.setdefault(name, []).append((tag[0], parts[1]))


def text(attributes, name, default=""):
    values = attributes.get(name)
    return values[0][1].decode("utf-8", "replace") if values else default


def number_of(attributes, name):
    values = attributes.get(name)
    return struct.unpack(">i", values[0][1])[0] if values and len(values[0][1]) == 4 else 0


def default_media():
    paper = (os.environ.get("LC_ALL") or os.environ.get("LC_PAPER") or os.environ.get("LANG")
             or locale.getlocale()[0] or "")
    country = re.match(r"[a-z]+_([A-Z]{2})", paper)
    return "na_letter_8.5x11in" if country and country[1] in LETTER_COUNTRIES else "iso_a4_210x297mm"


def media_size(name):
    width, height = MEDIA[name]
    return [("x-dimension", INTEGER, width), ("y-dimension", INTEGER, height)]


def media_collection(name):
    return [("media-size-name", KEYWORD, name), ("media-size", COLLECTION, media_size(name)),
            *((f"media-{side}-margin", INTEGER, MARGIN) for side in ("bottom", "left", "right", "top"))]


def printer_attributes():
    media = default_media()
    now = int(time.time())
    return [
        ("printer-uri-supported", URI_TAG, URI),
        ("uri-authentication-supported", KEYWORD, "none"),
        ("uri-security-supported", KEYWORD, "none"),
        ("printer-name", NAME_TAG, NAME),
        ("printer-info", TEXT, "Print with Android"),
        ("printer-location", TEXT, ""),
        ("printer-make-and-model", TEXT, "Android printing"),
        ("printer-more-info", URI_TAG, "http://localhost/"),
        ("device-uri", URI_TAG, "portal:/android"),
        # A local printer: black and white, colour, up to A3.
        ("printer-type", ENUM, 0x4 | 0x8 | 0x200 | 0x400 | 0x800),
        ("printer-is-shared", BOOLEAN, False),
        ("printer-is-temporary", BOOLEAN, False),
        ("printer-is-accepting-jobs", BOOLEAN, True),
        ("printer-state", ENUM, 3),
        ("printer-state-reasons", KEYWORD, "none"),
        ("printer-state-message", TEXT, ""),
        ("printer-state-change-time", INTEGER, now),
        ("printer-up-time", INTEGER, now),
        ("queued-job-count", INTEGER, 0),
        ("ipp-versions-supported", KEYWORD, "1.1", "2.0"),
        ("operations-supported", ENUM, *OPERATIONS),
        ("charset-configured", CHARSET, "utf-8"),
        ("charset-supported", CHARSET, "utf-8"),
        ("natural-language-configured", LANGUAGE, "en"),
        ("generated-natural-language-supported", LANGUAGE, "en"),
        ("compression-supported", KEYWORD, "none"),
        ("pdl-override-supported", KEYWORD, "attempted"),
        ("document-format-default", MIME, "application/pdf"),
        ("document-format-supported", MIME, "application/pdf"),
        ("multiple-document-jobs-supported", BOOLEAN, False),
        ("color-supported", BOOLEAN, True),
        ("print-color-mode-default", KEYWORD, "color"),
        ("print-color-mode-supported", KEYWORD, "color"),
        ("print-quality-default", ENUM, 4),
        ("print-quality-supported", ENUM, 4),
        ("printer-resolution-default", RESOLUTION, 300),
        ("printer-resolution-supported", RESOLUTION, 300),
        # Android's print screen asks for these.
        ("copies-default", INTEGER, 1),
        ("copies-supported", RANGE, (1, 1)),
        ("sides-default", KEYWORD, "one-sided"),
        ("sides-supported", KEYWORD, "one-sided"),
        ("media-default", KEYWORD, media),
        ("media-ready", KEYWORD, media),
        ("media-supported", KEYWORD, media, *(name for name in MEDIA if name != media)),
        ("media-size-supported", COLLECTION, *(media_size(name) for name in MEDIA)),
        ("media-col-supported", KEYWORD, "media-size", "media-size-name", "media-bottom-margin",
         "media-left-margin", "media-right-margin", "media-top-margin"),
        ("media-col-default", COLLECTION, media_collection(media)),
        ("media-col-ready", COLLECTION, media_collection(media)),
        ("media-col-database", COLLECTION, *(media_collection(name) for name in MEDIA)),
        *((f"media-{side}-margin-supported", INTEGER, MARGIN) for side in ("bottom", "left", "right", "top")),
        ("orientation-requested-default", ENUM, 3),
        ("orientation-requested-supported", ENUM, 3, 4, 5, 6),
        ("output-bin-default", KEYWORD, "face-down"),
        ("output-bin-supported", KEYWORD, "face-down"),
        ("job-creation-attributes-supported", KEYWORD, "copies", "media", "media-col", "orientation-requested",
         "print-color-mode", "print-quality", "sides"),
    ]


def ppd():
    """What `printer_attributes` says, in the older form."""
    papers = {name: MEDIA[media] for name, media in zip(PPD_NAMES, MEDIA)}
    default = dict(zip(MEDIA, PPD_NAMES))[default_media()]
    points = lambda value: round(value * 72 / 2540, 2)
    lines = [
        '*PPD-Adobe: "4.3"', '*FormatVersion: "4.3"', '*FileVersion: "1.0"', "*LanguageVersion: English",
        "*LanguageEncoding: ISOLatin1", '*PCFileName: "ANDROID.PPD"', '*Product: "(Android)"',
        '*Manufacturer: "Android"', '*ModelName: "Android printing"', '*ShortNickName: "Android printing"',
        '*NickName: "Android printing"', '*PSVersion: "(3010.000) 0"', '*LanguageLevel: "3"', "*ColorDevice: True",
        "*DefaultColorSpace: RGB", '*FileSystem: False', '*cupsVersion: 2.4', "*cupsManualCopies: False",
        '*cupsFilter2: "application/pdf application/pdf 0 -"',
    ]
    for option, title in (("PageSize", "Media Size"), ("PageRegion", "Media Size")):
        lines += [f"*OpenUI *{option}/{title}: PickOne", f"*OrderDependency: 10 AnySetup *{option}",
                  f"*Default{option}: {default}",
                  *(f'*{option} {name}: "<</PageSize[{points(width)} {points(height)}]>>setpagedevice"'
                    for name, (width, height) in papers.items()),
                  f"*CloseUI: *{option}"]
    edge = points(MARGIN)
    lines += [f"*DefaultImageableArea: {default}", f"*DefaultPaperDimension: {default}"]
    for name, (width, height) in papers.items():
        lines += [f'*ImageableArea {name}: "{edge} {edge} {points(width - MARGIN)} {points(height - MARGIN)}"',
                  f'*PaperDimension {name}: "{points(width)} {points(height)}"']
    lines += ["*OpenUI *ColorModel/Color Mode: PickOne", "*OrderDependency: 20 AnySetup *ColorModel",
              "*DefaultColorModel: RGB", '*ColorModel RGB/Color: ""', "*CloseUI: *ColorModel",
              "*DefaultResolution: 300dpi", "*DefaultFont: Courier", ""]
    return "\n".join(lines).encode()


def as_pdf(read):
    """`read` for the PDF of a PostScript document, or nothing when that can't be made."""
    if not shutil.which(GHOSTSCRIPT[0]):
        return None
    convert = subprocess.Popen(GHOSTSCRIPT, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)

    def feed():
        try:
            with convert.stdin:
                while piece := read(PIECE):
                    convert.stdin.write(piece)
        except (OSError, Broken):
            convert.kill()

    threading.Thread(target=feed, daemon=True).start()

    def converted(count):
        if convert.stdout.closed:
            return b""
        data = convert.stdout.read(count)
        if len(data) < count:
            convert.stdout.close()
            if convert.wait():
                raise Broken
        return data

    return converted


class Jobs:
    """The documents that went to Android. Nobody here learns what became of them there."""

    def __init__(self, send):
        self.send = send
        self.lock = threading.Lock()
        self.jobs = {}
        # Apps remember numbers across restarts of the desktop.
        self.next = int(time.time()) & 0x3FFFFFFF

    def create(self, title, user):
        with self.lock:
            self.next += 1
            now = int(time.time())
            job = {"id": self.next, "title": title or "Document", "user": user or "unknown",
                   "state": HELD, "created": now, "completed": now}
            self.jobs[job["id"]] = job
            while len(self.jobs) > MAX_JOBS:
                del self.jobs[next(iter(self.jobs))]
            return job

    def find(self, attributes):
        number = number_of(attributes, "job-id")
        if not number:
            tail = text(attributes, "job-uri").rpartition("/")[2]
            number = int(tail) if tail.isdigit() else 0
        with self.lock:
            return self.jobs.get(number)

    def print(self, job, read):
        """Send the document on in pieces, so its size doesn't matter."""
        job["state"], finished = PENDING, False
        piece = read(PIECE)
        if piece.startswith((b"%!", b"\x04%!")):
            rest, start = read, io.BytesIO(piece)
            read = as_pdf(lambda count: start.read(count) or rest(count))
            piece = read(PIECE) if read else b""
        if not piece.startswith(b"%PDF"):
            job["state"] = ABORTED
            return BAD_FORMAT
        try:
            while piece:
                self.send({"type": "print-data", "job": job["id"]}, piece)
                piece = read(PIECE)
            finished = True
        finally:
            job["state"] = COMPLETED if finished else ABORTED
            job["completed"] = int(time.time())
            self.send({"type": "print", "job": job["id"], "title": job["title"], "whole": finished})
        return OK

    @staticmethod
    def attributes(job):
        done = job["state"] >= CANCELED
        reasons = {COMPLETED: "job-completed-successfully", CANCELED: "job-canceled-by-user",
                   ABORTED: "aborted-by-system", HELD: "job-incoming"}
        return [
            ("job-id", INTEGER, job["id"]),
            ("job-uri", URI_TAG, f"ipp://localhost/jobs/{job['id']}"),
            ("job-printer-uri", URI_TAG, URI),
            ("job-name", NAME_TAG, job["title"]),
            ("job-originating-user-name", NAME_TAG, job["user"]),
            ("job-state", ENUM, job["state"]),
            ("job-state-reasons", KEYWORD, reasons.get(job["state"], "none")),
            ("time-at-creation", INTEGER, job["created"]),
            ("time-at-processing", INTEGER, job["created"]),
            *([("time-at-completed", INTEGER, job["completed"])] if done else []),
            ("job-media-sheets-completed", INTEGER, 0),
            ("job-k-octets", INTEGER, 0),
        ]


PRINT_JOB, VALIDATE_JOB, CREATE_JOB, SEND_DOCUMENT, CANCEL_JOB = 0x02, 0x04, 0x05, 0x06, 0x08
GET_JOB, GET_JOBS, GET_PRINTER = 0x09, 0x0A, 0x0B
CUPS_DEFAULT, CUPS_PRINTERS, CUPS_CLASSES = 0x4001, 0x4002, 0x4005
OPERATIONS = (PRINT_JOB, VALIDATE_JOB, CREATE_JOB, SEND_DOCUMENT, CANCEL_JOB, GET_JOB, GET_JOBS,
              GET_PRINTER, CUPS_DEFAULT, CUPS_PRINTERS)


def wanted(attributes, group):
    """The attributes that were asked for, or all of them."""
    names = {value.decode("utf-8", "replace") for _, value in attributes.get("requested-attributes", ())}
    everything = not names or names & {"all", "printer-description", "job-template", "job-description"}
    # RFC 8011: too large to send unasked.
    chosen = [item for item in group
              if item[0] in names or everything and item[0] != "media-col-database"]
    return b"".join(attribute(name, tag, *values) for name, tag, *values in chosen)


def answer(jobs, read):
    """The reply to one request, whose document `read` continues with."""
    operation, number, attributes = parse(read)
    status, groups = OK, b""

    def document_of(job):
        declared = text(attributes, "document-format", "application/pdf")
        if declared not in ("application/pdf", "application/postscript", "application/octet-stream",
                            "application/vnd.cups-raw"):
            job["state"] = ABORTED
            return BAD_FORMAT
        return jobs.print(job, read)

    def described(job):
        return bytes([JOB]) + wanted(attributes, jobs.attributes(job))

    if operation in (GET_PRINTER, CUPS_DEFAULT, CUPS_PRINTERS):
        asked = text(attributes, "printer-uri").rstrip("/")
        if asked and "/printers/" in asked and not asked.endswith(f"/{NAME}"):
            status = NOT_FOUND
        else:
            groups = bytes([PRINTER]) + wanted(attributes, printer_attributes())
    elif operation == CUPS_CLASSES:
        status = NOT_FOUND
    elif operation == VALIDATE_JOB:
        pass
    elif operation in (PRINT_JOB, CREATE_JOB):
        job = jobs.create(text(attributes, "job-name") or text(attributes, "document-name"),
                          text(attributes, "requesting-user-name"))
        if operation == PRINT_JOB:
            status = document_of(job)
        groups = described(job)
    elif operation in (SEND_DOCUMENT, CANCEL_JOB, GET_JOB):
        job = jobs.find(attributes)
        if job is None:
            status = NOT_FOUND
        elif operation == SEND_DOCUMENT:
            status = document_of(job) if job["state"] == HELD else TOO_LATE
            groups = described(job)
        elif operation == CANCEL_JOB:
            if job["state"] == HELD:
                job["state"] = CANCELED
            else:
                status = TOO_LATE
        else:
            groups = described(job)
    elif operation == GET_JOBS:
        which = text(attributes, "which-jobs", "not-completed")
        with jobs.lock:
            listed = [job for job in reversed(jobs.jobs.values())
                      if which == "all" or (which == "completed") == (job["state"] >= CANCELED)]
        limit = number_of(attributes, "limit")
        groups = b"".join(described(job) for job in listed[:limit or None])
    else:
        status = UNSUPPORTED
    return (struct.pack(">BBHIB", 2, 0, status, number, OPERATION)
            + attribute("attributes-charset", CHARSET, "utf-8")
            + attribute("attributes-natural-language", LANGUAGE, "en")
            + groups + bytes([END]))


class Body:
    """A request's body, sent whole or in chunks."""

    def __init__(self, file, length):
        self.file, self.left, self.chunked = file, length or 0, length is None
        self.ended = False

    def more(self):
        if self.left or not self.chunked or self.ended:
            return
        line = self.file.readline(80).strip() or self.file.readline(80).strip()
        try:
            self.left = int(line.partition(b";")[0], 16)
        except ValueError:
            raise Broken from None
        if not self.left:
            self.ended = True
            while self.file.readline(MAX_HEADER).strip():
                pass

    def read(self, count):
        out = bytearray()
        while len(out) < count:
            self.more()
            if not self.left:
                break
            data = self.file.read(min(count - len(out), self.left))
            if not data:
                raise Broken
            self.left -= len(data)
            out += data
        return bytes(out)


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = 120

    def do_POST(self):
        chunked = "chunked" in self.headers.get("Transfer-Encoding", "").lower()
        length = self.headers.get("Content-Length", "0")
        body = Body(self.rfile, None if chunked else int(length) if length.isdigit() else 0)
        try:
            reply = answer(self.server.jobs, body.read)
            # A refused document still has to be read before the reply is.
            while body.read(PIECE):
                pass
        except Broken:
            self.close_connection = True
            self.send_error(400)
            return
        self.reply(200, "application/ipp", reply)

    def do_GET(self):
        if self.path == f"/printers/{NAME}.ppd":
            self.reply(200, "application/vnd.cups-ppd", ppd())
        else:
            self.reply(404, "text/plain", b"")  # CUPS's web page.

    do_HEAD = do_GET

    def reply(self, status, kind, data):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def address_string(self):
        return "local"

    def log_message(self, *_):
        pass


class Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True

    def handle_error(self, request, client_address):
        pass  # The app went away.


def in_use(path):
    """Whether a CUPS of the user's own answers there."""
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as probe:
        try:
            probe.connect(path)
            return True
        except OSError:
            return False


def serve(send, path=SOCKET):
    """Be the desktop's printer until the process ends. `send` takes a message and bytes for Android."""
    if in_use(path):
        return
    try:
        os.unlink(path)
    except FileNotFoundError:
        pass
    server = Server(path, Handler)
    os.chmod(path, 0o666)
    server.jobs = Jobs(send)
    server.serve_forever(poll_interval=3600)
