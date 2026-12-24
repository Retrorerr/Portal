import http.client
import importlib.util
import io
import os
from pathlib import Path
import socket
import struct
import sys
import tempfile
import threading
import time
import unittest
import unittest.mock


SOURCE = Path(__file__).resolve().parents[1] / "assets/portal-printer.py"
SPEC = importlib.util.spec_from_file_location("portal_printer", SOURCE)
PRINTER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PRINTER)

PDF = b"%PDF-1.7\n" + b"x" * (PRINTER.PIECE * 2)


def request(operation, *attributes, number=7):
    return (struct.pack(">BBHIB", 2, 0, operation, number, PRINTER.OPERATION)
            + PRINTER.attribute("attributes-charset", PRINTER.CHARSET, "utf-8")
            + b"".join(PRINTER.attribute(*item) for item in attributes)
            + bytes([PRINTER.END]))


class PrinterTests(unittest.TestCase):
    def setUp(self):
        self.sent = []
        self.jobs = PRINTER.Jobs(lambda message, data=None: self.sent.append((message, data)))

    def ask(self, operation, *attributes, document=b""):
        reply = PRINTER.answer(self.jobs, io.BytesIO(request(operation, *attributes) + document).read)
        # A reply is laid out as a request is, with the status in place of the operation.
        return PRINTER.parse(io.BytesIO(reply).read)

    def test_a_document_reaches_android_whole_and_in_pieces(self):
        status, number, reply = self.ask(PRINTER.PRINT_JOB, ("job-name", PRINTER.NAME_TAG, "Réport"), document=PDF)
        self.assertEqual((status, number), (PRINTER.OK, 7))
        self.assertEqual(PRINTER.number_of(reply, "job-state"), PRINTER.COMPLETED)
        *pieces, (end, nothing) = self.sent
        self.assertEqual(b"".join(data for _, data in pieces), PDF)
        self.assertLessEqual(max(len(data) for _, data in pieces), PRINTER.PIECE)
        self.assertEqual((end["type"], end["title"], end["whole"], nothing), ("print", "Réport", True, None))
        self.assertEqual({message["job"] for message, _ in self.sent}, {end["job"]})

    def test_cups_creates_a_job_and_then_sends_its_document(self):
        _, _, job = self.ask(PRINTER.CREATE_JOB)
        wanted = ("job-id", PRINTER.INTEGER, PRINTER.number_of(job, "job-id"))
        self.assertEqual(self.ask(PRINTER.SEND_DOCUMENT, wanted, document=PDF)[0], PRINTER.OK)
        self.assertEqual(self.ask(PRINTER.SEND_DOCUMENT, wanted, document=PDF)[0], PRINTER.TOO_LATE)
        self.assertEqual(self.ask(PRINTER.CANCEL_JOB, wanted)[0], PRINTER.TOO_LATE)
        self.assertEqual(self.ask(PRINTER.GET_JOB, ("job-id", PRINTER.INTEGER, 1))[0], PRINTER.NOT_FOUND)

    def test_a_document_cut_off_is_never_printed(self):
        def read(count, source=io.BytesIO(request(PRINTER.PRINT_JOB) + PDF[:PRINTER.PIECE])):
            data = source.read(count)
            if not data:
                raise PRINTER.Broken
            return data

        with self.assertRaises(PRINTER.Broken):
            PRINTER.answer(self.jobs, read)
        self.assertFalse(self.sent[-1][0]["whole"])

    def test_postscript_becomes_pdf_where_it_can(self):
        document = b"%!PS-Adobe-3.0\n" + b"% padding\n" * PRINTER.PIECE
        with unittest.mock.patch.object(PRINTER, "GHOSTSCRIPT", ("no-such-program",)):
            self.assertEqual(self.ask(PRINTER.PRINT_JOB, document=document)[0], PRINTER.BAD_FORMAT)
        self.assertEqual(self.sent, [])
        convert = "import sys; data = sys.stdin.buffer.read(); sys.stdout.buffer.write(b'%PDF' + data)"
        with unittest.mock.patch.object(PRINTER, "GHOSTSCRIPT", (sys.executable, "-c", convert)):
            self.assertEqual(self.ask(PRINTER.PRINT_JOB, document=document)[0], PRINTER.OK)
        self.assertEqual(b"".join(data for _, data in self.sent if data), b"%PDF" + document)
        with unittest.mock.patch.object(PRINTER, "GHOSTSCRIPT", (sys.executable, "-c", "raise SystemExit(1)")):
            with self.assertRaises(PRINTER.Broken):
                self.ask(PRINTER.PRINT_JOB, document=document)

    def test_the_older_description_agrees(self):
        self.assertEqual(len(PRINTER.PPD_NAMES), len(PRINTER.MEDIA))
        lines = PRINTER.ppd().decode("ascii").splitlines()
        self.assertEqual(lines[0], '*PPD-Adobe: "4.3"')
        self.assertIn('*PaperDimension Letter: "612.0 792.0"', lines)
        self.assertEqual(sum(line.startswith("*OpenUI") for line in lines),
                         sum(line.startswith("*CloseUI") for line in lines))

    def test_nothing_else(self):
        self.assertEqual(self.ask(PRINTER.PRINT_JOB, document=b"plain text")[0], PRINTER.BAD_FORMAT)
        self.assertEqual(self.ask(PRINTER.PRINT_JOB, ("document-format", PRINTER.MIME, "image/jpeg"),
                                  document=PDF)[0], PRINTER.BAD_FORMAT)
        self.assertEqual(self.sent, [])

    def test_the_printer_describes_itself(self):
        status, _, all_of_it = self.ask(PRINTER.CUPS_DEFAULT)
        self.assertEqual((status, PRINTER.text(all_of_it, "printer-name")), (PRINTER.OK, "Android"))
        _, _, asked = self.ask(PRINTER.GET_PRINTER, ("requested-attributes", PRINTER.KEYWORD, "printer-state"))
        self.assertIn("printer-state", asked)
        self.assertNotIn("printer-name", asked)
        other = ("printer-uri", PRINTER.URI_TAG, "ipp://localhost/printers/Other")
        self.assertEqual(self.ask(PRINTER.GET_PRINTER, other)[0], PRINTER.NOT_FOUND)

    def test_nonsense_is_refused(self):
        for data in (b"", b"\2\0\0\2\0\0\0\1", request(PRINTER.PRINT_JOB)[:-1], b"\2\0\0\2\0\0\0\1\1\x42\xff\xff"):
            with self.assertRaises(PRINTER.Broken):
                PRINTER.answer(self.jobs, io.BytesIO(data).read)


@unittest.skipUnless(hasattr(socket, "AF_UNIX"), "needs Unix sockets")
class SocketTests(unittest.TestCase):
    def test_prints_over_http_and_leaves_a_real_cups_alone(self):
        sent = []
        with tempfile.TemporaryDirectory() as directory:
            path = os.path.join(directory, "cups.sock")
            serve = lambda: PRINTER.serve(lambda message, data=None: sent.append((message, data)), path)
            threading.Thread(target=serve, daemon=True).start()
            deadline = time.monotonic() + 10
            while not PRINTER.in_use(path) and time.monotonic() < deadline:
                time.sleep(0.01)
            serve()  # Returns: something answers there.
            connection = http.client.HTTPConnection("localhost", timeout=10)
            connection.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            connection.sock.connect(path)
            for body in (request(PRINTER.PRINT_JOB) + PDF, iter((request(PRINTER.PRINT_JOB), PDF))):
                connection.request("POST", "/printers/Android", body, {"Content-Type": "application/ipp"},
                                   encode_chunked=not isinstance(body, bytes))
                reply = connection.getresponse()
                status, _, _ = PRINTER.parse(io.BytesIO(reply.read()).read)
                self.assertEqual((reply.status, status), (200, PRINTER.OK))
            connection.close()
        self.assertEqual(b"".join(data for _, data in sent if data), PDF * 2)


if __name__ == "__main__":
    unittest.main()
