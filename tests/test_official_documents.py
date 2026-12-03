import io
import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from new_product_rules import contract_fields, specification_values
from official_documents import as_html
from test_new_product_pipeline import docx
from test_new_product_rules import CONTRACT


class OfficialDocumentTests(unittest.TestCase):
    def test_docx_preserves_structured_chinese_table_and_units(self):
        self.assertEqual(specification_values(contract_fields(docx(CONTRACT), "aa")), (1.0, 20.0))

    def test_pdf_layout_is_read_from_original_bytes(self):
        from pypdf import PdfWriter
        from pypdf.generic import DictionaryObject, NameObject, DecodedStreamObject
        writer = PdfWriter()
        page = writer.add_blank_page(width=600, height=800)
        font = DictionaryObject({NameObject("/Type"): NameObject("/Font"),
                                 NameObject("/Subtype"): NameObject("/Type1"),
                                 NameObject("/BaseFont"): NameObject("/Courier")})
        page[NameObject("/Resources")] = DictionaryObject({NameObject("/Font"): DictionaryObject({NameObject("/F1"): writer._add_object(font)})})
        stream = DecodedStreamObject()
        stream.set_data(b"BT /F1 12 Tf 50 700 Td (Code          AA) Tj 0 -20 Td (Lot           1) Tj ET")
        page[NameObject("/Contents")] = writer._add_object(stream)
        original = io.BytesIO()
        writer.write(original)
        html = as_html(original.getvalue())
        self.assertIn(b"<td>Code</td>", html)
        self.assertIn(b"<td>AA</td>", html)
        self.assertIn(b"<td>1</td>", html)

    def test_doc_uses_bounded_local_conversion_and_no_shell(self):
        body = bytes.fromhex("d0cf11e0a1b11ae1") + b"local test"
        with patch("official_documents.shutil.which", side_effect=lambda name: name if name == "textutil" else None), patch("official_documents.subprocess.run", return_value=SimpleNamespace(stdout=CONTRACT)) as convert:
            self.assertEqual(specification_values(contract_fields(body, "aa")), (1.0, 20.0))
        self.assertEqual(convert.call_args.kwargs["timeout"], 20)
        self.assertNotIn("shell", convert.call_args.kwargs)
        with patch("official_documents.shutil.which", return_value=None):
            with self.assertRaisesRegex(RuntimeError, "requires"):
                as_html(body)

    def test_linux_docbook_tables_preserve_cells(self):
        xml = b'<article><para>notice</para><tgroup><tbody><row><entry>Code</entry><entry>AA</entry></row></tbody></tgroup></article>'
        with patch("official_documents.shutil.which", side_effect=lambda name: name if name == "antiword" else None), patch("official_documents.subprocess.run", return_value=SimpleNamespace(stdout=xml)) as convert:
            html = as_html(bytes.fromhex("d0cf11e0a1b11ae1"))
        self.assertIn(b"<td>AA</td>", html)
        self.assertEqual(convert.call_args.args[0][:3], ["antiword", "-x", "db"])

    def test_unsupported_binary_and_broken_or_oversized_docx_fail(self):
        for body in (b"", b"captcha", b"PK\x03\x04broken", b"%PDF-invalid"):
            with self.subTest(body=body), self.assertRaises(Exception):
                as_html(body)
        with patch("official_documents.MAX_BYTES", 100):
            with self.assertRaisesRegex(ValueError, "oversized"):
                as_html(CONTRACT)
        out = io.BytesIO()
        with zipfile.ZipFile(out, "w") as archive:
            archive.writestr("word/document.xml", b"x" * 1000)
        with patch("official_documents.MAX_BYTES", 500):
            with self.assertRaisesRegex(ValueError, "versized"):
                as_html(out.getvalue())
