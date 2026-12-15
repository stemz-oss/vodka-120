import csv
import os
from pathlib import Path
import tempfile
import unittest
import paced_report as p


def row(kind,t,**values):
    r=dict.fromkeys(p.HEADER)
    r.update(kind=kind,unix_us=t*1e6,qpc=t*1e6,dropped=0)
    r.update(values)
    return r


def write(path,rows,header=p.HEADER):
    with path.open('w',newline='') as f:
        writer=csv.writer(f)
        writer.writerow(header)
        for r in rows: writer.writerow([r.get(k) for k in header])


class Tests(unittest.TestCase):
    def test_disagreement_between_wall_and_monotonic_timestamps(self):
        rows=[row('dlss',i,dt_us=1000000,sl_shown=60,sl_status=0,sl_continuous=1) for i in range(3)]
        for r in rows: r['qpc']*=10
        rows[1]['unix_us']+=13
        self.assertTrue(p.summarize(rows,0,2e6)['overlap'])
        result=p.summarize(p.monotonic(rows,10_000_000),0,2e6)
        self.assertFalse(result['overlap'])
        self.assertEqual(result['rate'],60)

    def test_rate_is_count_weighted_by_elapsed_and_zero_is_valid(self):
        rows=[row('dlss',0),row('dlss',1,dt_us=1000000,sl_shown=60,sl_status=0,sl_continuous=1),
              row('dlss',3,dt_us=2000000,sl_shown=60,sl_status=0,sl_continuous=1),
              row('dlss',4,dt_us=1000000,sl_shown=0,sl_status=0,sl_continuous=1)]
        s=p.summarize(rows,0,4e6)
        self.assertEqual(s['rate'],30)
        self.assertEqual(s['coverage'],1)
        self.assertEqual(s['one_or_zero'],1)

    def test_transition_error_missing_and_boundary_are_excluded(self):
        rows=[row('dlss',1,dt_us=1000000,sl_shown=60,sl_status=0,sl_continuous=0),
              row('dlss',2,dt_us=1000000,sl_shown=60,sl_status=-1,sl_continuous=1),
              row('dlss',3,dt_us=1000000,sl_shown=None,sl_status=0,sl_continuous=1),
              row('dlss',4,dt_us=1000000,sl_shown=60,sl_status=0,sl_continuous=1)]
        s=p.summarize(rows,0,4e6)
        self.assertEqual(s['rate'],60)
        self.assertEqual(s['coverage'],.25)
        self.assertEqual(s['failures'],1)
        self.assertEqual(s['missing_shown'],1)
        self.assertIsNone(p.summarize(rows,3.5e6,4e6)['rate'])

    def test_pace_stretches_hitches_and_missing_first_dt(self):
        rows=[row('pace',0,pace_us=5000),row('pace',.033,dt_us=33000,pace_us=1000),
              row('pace',.1,dt_us=67000,pace_us=0),row('pace',1,pace_us=100)]
        s=p.summarize(rows,0,1e6)
        self.assertEqual(s['pace_starts'],2)
        self.assertEqual(s['hitches'],1)
        self.assertEqual(s['pace']['p95'],67)
        self.assertEqual(s['wait']['n'],4)

    def test_overlap_suppresses_rate(self):
        rows=[row('dlss',1,dt_us=1000000,sl_shown=2,sl_status=0,sl_continuous=1),
              row('dlss',1.5,dt_us=1000000,sl_shown=2,sl_status=0,sl_continuous=1)]
        s=p.summarize(rows,0,2e6)
        self.assertTrue(s['overlap'])
        self.assertIsNone(s['rate'])

    def test_newest_skips_old_schema_and_empty_directory(self):
        with tempfile.TemporaryDirectory() as d:
            folder=Path(d)
            with self.assertRaises(ValueError): p.newest(folder)
            current=folder/'water-current.csv'
            old=folder/'water-old.csv'
            write(current,[])
            write(old,[],p.BASE)
            os.utime(current,(100,100))
            os.utime(old,(200,200))
            self.assertEqual(p.newest(folder),(current,1))

    def test_parse_old_kinds_signed_status_and_truncated_rows(self):
        with tempfile.TemporaryDirectory() as d:
            path=Path(d)/'trace.csv'
            write(path,[row('present',0,dt_us=33000),row('water',1,x=0,y=1,z=1),
                        row('origin',2),row('pace',3,pace_us=2000),
                        row('dlss',4,sl_status=-1,sl_continuous='true')])
            with path.open('a') as f: f.write('pace,unfinished\n')
            rows,warnings=p.load(path)
            self.assertEqual(len(rows),5)
            self.assertEqual(rows[-1]['sl_status'],-1)
            self.assertEqual(len(warnings),1)

    def test_five_second_windows_and_honest_disclaimers(self):
        rows=[row('pace',0)]+[row('dlss',i,dt_us=1000000,sl_shown=60,sl_status=0,sl_continuous=1) for i in range(1,11)]
        result=p.report(rows,[])
        self.assertIn('60.000 frames/s',result)
        self.assertIn('display scanout',result)
        self.assertIn('native game clock',result)
        self.assertIn('0.000,5.000,5.000',result)
        self.assertIn('5.000,5.000,5.000',result)
        self.assertEqual(p.report([],[]),'The trace contains no complete valid rows.')


if __name__=='__main__': unittest.main()
