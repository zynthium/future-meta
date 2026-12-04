"""Convert official attachments to conservative, structured HTML for parsing."""

import io
import re
import shutil
import subprocess
import tempfile
import zipfile
from html import escape
from html.parser import HTMLParser
from pathlib import Path
from xml.etree import ElementTree as ET

from catalog_guard import decode

MAX_BYTES = 8 * 1024 * 1024


def _layout_html(text):
    # Preserve table columns; never infer numeric fields from unstructured prose.
    tables, rows = [], []
    for line in text.splitlines():
        cells = re.split(r"\s{2,}|\t", line.strip())
        if len(cells) >= 2:
            rows.append("<tr>" + "".join(f"<td>{escape(c)}</td>" for c in cells) + "</tr>")
        elif rows:
            tables.append("<table>" + "".join(rows) + "</table>")
            rows = []
    if rows:
        tables.append("<table>" + "".join(rows) + "</table>")
    return ("<p>" + escape(text) + "</p>" + "".join(tables)).encode()


def visible_text(body):
    class Visible(HTMLParser):
        def __init__(self):
            super().__init__()
            self.hidden = 0
            self.parts = []

        def handle_starttag(self, tag, attrs):
            if tag in ("script", "style"):
                self.hidden += 1

        def handle_endtag(self, tag):
            if tag in ("script", "style") and self.hidden:
                self.hidden -= 1

        def handle_data(self, data):
            if not self.hidden:
                self.parts.append(data)

    parser = Visible()
    parser.feed(decode(as_html(body)))
    return "".join(parser.parts)


def as_html(body):
    if not body or len(body) > MAX_BYTES:
        raise ValueError("Empty/oversized official document")
    if body.startswith(b"PK\x03\x04"):
        with zipfile.ZipFile(io.BytesIO(body)) as archive:
            info = archive.getinfo("word/document.xml")
            if info.file_size > MAX_BYTES:
                raise ValueError("Oversized official DOCX XML")
            root = ET.fromstring(archive.read(info))
        ns = {"w": "http://schemas.openxmlformats.org/wordprocessingml/2006/main"}
        if any(root.findall(".//w:" + tag, ns) for tag in ("ins", "del", "moveFrom", "moveTo")):
            raise ValueError("Official DOCX contains unresolved tracked changes")
        parts = []
        for node in root.findall("w:body/*", ns):
            if node.tag.endswith("}tbl"):
                rows = []
                for row in node.findall("w:tr", ns):
                    cells = ["".join(cell.itertext()) if not cell.findall(".//w:t", ns)
                             else "".join(t.text or "" for t in cell.findall(".//w:t", ns))
                             for cell in row.findall("w:tc", ns)]
                    rows.append("<tr>" + "".join(f"<td>{escape(c)}</td>" for c in cells) + "</tr>")
                parts.append("<table>" + "".join(rows) + "</table>")
            else:
                text = "".join(t.text or "" for t in node.findall(".//w:t", ns))
                parts.append(f"<p>{escape(text)}</p>")
        return "".join(parts).encode()
    if body.startswith(b"%PDF-"):
        from pypdf import PdfReader

        reader = PdfReader(io.BytesIO(body))
        if reader.is_encrypted or len(reader.pages) > 100:
            raise ValueError("Encrypted/oversized official PDF")
        return _layout_html("\n".join(page.extract_text(extraction_mode="layout") or "" for page in reader.pages))
    if body.startswith(bytes.fromhex("d0cf11e0a1b11ae1")):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "official.doc"
            path.write_bytes(body)
            if shutil.which("textutil"):
                result = subprocess.run(["textutil", "-convert", "html", "-stdout", str(path)],
                                        capture_output=True, check=True, timeout=20)
                return result.stdout
            if shutil.which("antiword"):
                result = subprocess.run(["antiword", "-x", "db", str(path)],
                                        capture_output=True, check=True, timeout=20)
                root = ET.fromstring(result.stdout)
                # DocBook contains paragraphs plus explicit row/entry tables.
                parts = [f"<p>{escape(''.join(p.itertext()))}</p>" for p in root.iter("para")]
                for table in root.iter("tgroup"):
                    parts.append("<table>" + "".join(
                        "<tr>" + "".join(f"<td>{escape(''.join(c.itertext()))}</td>" for c in row.findall("entry")) + "</tr>"
                        for row in table.iter("row")) + "</table>")
                return "".join(parts).encode()
            raise RuntimeError("Official DOC requires textutil or antiword")
    text = decode(body)
    if not re.search(r"<(?:html|table|article|div|p)\b", text, re.I):
        raise ValueError("Unsupported official document format")
    return text.encode()
