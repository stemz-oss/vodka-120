import csv
from pathlib import Path
import tempfile
import unittest
import report

class ReportTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.addCleanup(self.tmp.cleanup)
        self.root=Path(self.tmp.name)
    def write(self,name,rows):
        p=self.root/name
        keys=list(dict.fromkeys(k for r in rows for k in r))
        with p.open('w',newline='') as f:
            w=csv.DictWriter(f,keys);w.writeheader();w.writerows(rows)
        return p
    def flow(self,same=True):
        return self.write('flow-1-9.csv',[
            dict(stage='sync',qpc=1000,a=1000,b=1700000000000000),
            dict(stage='tick',qpc=1100,reflex_frame=1,tid=10,cycles=100),
            dict(stage='io_read',qpc=1120,a=30000,tid=12),
            dict(stage='done',qpc=1140,reflex_frame=1,tid=10 if same else 11,cycles=1000100),
            dict(stage='tick',qpc=2100,reflex_frame=2,tid=10),
            dict(stage='done',qpc=2180,reflex_frame=2,tid=10)])
    def test_missing_partner_and_fields(self):
        out,stats=report.analyze(self.flow())
        self.assertIn('NO WATER PARTNER',out)
        self.assertEqual(stats['tick->done'],([40.,80.],[1.]))
        self.assertIn('overlap io_read',out)
    def test_cross_thread_no_cycles(self):
        _,stats=report.analyze(self.flow(False))
        self.assertEqual(stats['tick->done'][1],[])
    def test_selected_gpu_and_zero_shown(self):
        path=self.flow()
        self.write('water-1-9.csv',[
            dict(kind='pace',qpc=1100,reflex_frame=1),
            dict(kind='dlss',qpc=1140,reflex_frame=1,dt_us=40000,sl_status=0,sl_continuous=1,sl_shown=0)])
        self.write('gpu-9.csv',[dict(qpc=1125,util_pct=96)])
        self.write('gpu-1-9.csv',[dict(qpc=1125,util_pct=51),dict(qpc=2170,util_pct=89)])
        out,stats=report.analyze(path)
        self.assertEqual(stats['tick->done'][0],[40.])
        self.assertIn('util_pct 51.000/51.000/51.000',out)
        self.assertIn(' 0.00 reported FPS',out)
    def test_water_partner_by_qpc(self):
        path=self.flow()
        self.write('water-10-9.csv',[dict(kind='origin',qpc=5000000)])
        self.write('water-1-9.csv',[
            dict(kind='pace',qpc=1100,reflex_frame=1),
            dict(kind='dlss',qpc=1140,reflex_frame=1,dt_us=40000,sl_status=0,sl_continuous=1,sl_shown=2)])
        self.write('gpu-9.csv',[dict(qpc=1125,graphics_mhz=2235)])
        out,_=report.analyze(path)
        self.assertIn(' 50.00 reported FPS',out)
        self.assertIn('graphics_mhz 2235.000/2235.000/2235.000',out)
    def test_active_filters_failed_and_last(self):
        p=self.flow()
        self.write('water-1-9.csv',[
            dict(kind='pace',qpc=1100,reflex_frame=1),
            dict(kind='dlss',qpc=1140,reflex_frame=1,dt_us=40000,sl_status=0,sl_continuous=1,sl_shown=2),
            dict(kind='pace',qpc=2100,reflex_frame=2),
            dict(kind='dlss',qpc=2180,reflex_frame=2,dt_us=80000,sl_status=1,sl_continuous=1,sl_shown=2)])
        _,stats=report.analyze(p)
        self.assertEqual(stats['tick->done'][0],[40.])
        _,stats=report.analyze(p,last=.5)
        self.assertEqual(stats['tick->done'][0],[])
    def test_missing_sync_rejected(self):
        p=self.write('flow-1-9.csv',[dict(stage='done',qpc=1)])
        with self.assertRaises(ValueError):report.analyze(p)
    def test_quantiles(self):
        self.assertEqual(report.percentile([0,100],.95),95)
    def test_duplicate_stage_omitted(self):
        p=self.flow()
        with p.open('a') as f:f.write('tick,1110,,,1,10,200\n')
        _,stats=report.analyze(p)
        self.assertEqual(stats['tick->done'][0],[80.])

if __name__=='__main__':unittest.main()
