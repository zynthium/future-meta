"""Initial contract applicability must come from a substantive official link."""
import copy
import hashlib
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts'))
import collect_settle_params as collector
import new_product_discovery as discovery
import new_product_admission as admission
from test_new_product_pipeline import HOME, PRODUCT, NOTICE, DOC, website

CATALOG = HOME + 'gfex/tzts/list_yw.shtml'
SECOND = HOME + 'gfex/tzts/list_yw_2.shtml'
THIRD = HOME + 'gfex/tzts/list_yw_3.shtml'
PUBLICATION = HOME + 'release.html'


class PublicationBindingTests(unittest.TestCase):
    def setUp(self):
        self.site = website()
        # The launch article links the current product only in the global menu.
        self.site[NOTICE] = self.site[NOTICE].split(b'<a ')[0] + f'<nav><a href="{PRODUCT}">测试品种</a></nav>'.encode()
        self.site[HOME] += f'<a href="{CATALOG}">通知公告</a>'.encode()
        self.site[HOME] += f'<a href="{HOME}marketing.html">产品讲堂</a>'.encode()
        self.site[CATALOG] = b"<div>2026-11-20<script>createPageHTML('page_div',3,1,'list_yw','shtml',20);</script></div>"
        self.site[CATALOG] += '<div>测试品种期货合约自2026年11月26日（星期四）起上市交易。</div>'.encode()
        self.site[SECOND] = (f'<div><meta content="2026-12-04"><div class="item_time"><span class="dd">06</span><span class="yyMM">2026.11</span></div><a href="{PUBLICATION}">关于发布测试品种期货和期权合约及规则的通知</a>'
                            "<script>createPageHTML('page_div',3,2,'list_yw','shtml',20);</script></div>").encode()
        self.site[PUBLICATION] = (f'<article>《测试品种期货合约》现予以发布，自发布之日起实施。2026年11月6日</article>'
                                  f'<a href="{DOC}">附件1：测试品种期货合约</a>'
                                  f'<a href="{HOME}option.docx">广州期货交易所测试品种期权合约</a>').encode()
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.calls = []

    def discover(self):
        def fetch(url):
            self.calls.append(url)
            return self.site[url]
        with patch.object(collector, 'fetch_with_browser_fallback', side_effect=fetch):
            return discovery.discover('GFEX', 'aa', '2026-11-26',
                                      collector.RawStore(Path(self.temp.name), None, False))

    def test_separate_initial_publication_binds_original_and_stops_older_pages(self):
        bundle = self.discover()
        self.assertEqual(bundle['sources'][0]['url'], DOC)
        self.assertEqual(bundle['sources'][1]['url'], NOTICE)
        publication = bundle['contract_publication']
        self.assertEqual(publication['published_on'], '2026-11-06')
        self.assertEqual(publication['source']['url'], PUBLICATION)
        self.assertEqual(publication['source']['sha256'], hashlib.sha256(self.site[PUBLICATION]).hexdigest())
        self.assertIn(SECOND, self.calls)
        self.assertNotIn(THIRD, self.calls)
        bundle['binding_sha256'] = admission.binding(bundle)
        admission.validate('GFEX.aa', bundle, '2026-11-26')

    def test_global_navigation_alone_does_not_bind_current_product_to_launch(self):
        self.site[HOME] = self.site[HOME].split(f'<a href="{CATALOG}"'.encode())[0]
        with self.assertRaisesRegex(ValueError, 'No complete official launch evidence'):
            self.discover()

    def test_rule_published_after_launch_is_not_applied_retrospectively(self):
        self.site[PUBLICATION] = self.site[PUBLICATION].replace('11月6日'.encode(), '11月27日'.encode())
        with self.assertRaisesRegex(ValueError, 'after launch'):
            self.discover()

    def test_missing_effective_publication_date_is_not_a_page_timestamp(self):
        self.site[PUBLICATION] = self.site[PUBLICATION].replace('2026年11月6日'.encode(), b'')
        with self.assertRaisesRegex(ValueError, 'publication date'):
            self.discover()

    def test_persisted_publication_date_and_source_remain_validated(self):
        bundle = self.discover()
        for field in ('published_on', 'source'):
            altered = copy.deepcopy(bundle)
            if field == 'published_on':
                altered['contract_publication'][field] = '2026-11-27'
            else:
                altered['contract_publication'][field]['url'] = 'https://outside.example/rules'
            altered['binding_sha256'] = admission.binding(altered)
            with self.assertRaises(ValueError):
                admission.validate('GFEX.aa', altered, '2026-11-26')

    def test_linked_marketing_image_is_not_an_original_contract(self):
        image = HOME + 'launch.jpg'
        self.site[HOME] += f'<a href="{image}">测试品种期货挂牌上市</a>'.encode()
        bundle = self.discover()
        self.assertEqual(bundle['sources'][0]['url'], DOC)
        self.assertNotIn(image, self.calls)

    def test_gfex_notice_pagination_past_page_three_does_not_hit_depth_limit(self):
        fourth = HOME + 'gfex/tzts/list_yw_4.shtml'
        self.site[CATALOG] = b"<div>2026-11-24<script>createPageHTML('page_div',4,1,'list_yw','shtml',20);</script></div>"
        self.site[SECOND] = b"<div>2026-11-20<script>createPageHTML('page_div',4,2,'list_yw','shtml',20);</script></div>"
        self.site[THIRD] = b"<div>2026-11-15<script>createPageHTML('page_div',4,3,'list_yw','shtml',20);</script></div>"
        self.site[fourth] = (
            f'<div><div class="item_time"><span class="dd">06</span><span class="yyMM">2026.11</span></div>'
            f'<a href="{PUBLICATION}">关于发布测试品种期货和期权合约及规则的通知</a>'
            "<script>createPageHTML('page_div',4,4,'list_yw','shtml',20);</script></div>"
        ).encode()
        bundle = self.discover()
        self.assertEqual(bundle['sources'][0]['url'], DOC)
        self.assertEqual(bundle['contract_publication']['published_on'], '2026-11-06')
        self.assertIn(fourth, self.calls)
