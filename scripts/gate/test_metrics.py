import argparse
import json
import unittest
from unittest.mock import patch

from git_fixture import GitRepoFixture
import metrics


class MetricsTests(GitRepoFixture, unittest.TestCase):
    def test_history_counts_review_before_merge_and_behind_main(self):
        self.write('contracts/api.json', '{}')
        self.commit()
        sha = self.git('rev-parse', 'HEAD')
        self.git('remote', 'add', 'origin', '.')
        self.git('branch', '-M', 'trunk')
        self.git('fetch', '-q', 'origin', 'trunk')
        cfg = dict(self.cfg, repository='example/repo', base='origin/other')
        pr = {'number': 1, 'title': 'Add API', 'body': '', 'mergedAt': '2026-08-02T12:00:00Z', 'mergeCommit': {'oid': sha}, 'headRefOid': sha, 'author': {'login': 'author'}}
        def api(endpoint):
            if endpoint == 'repos/example/repo':
                return {'default_branch': 'trunk'}
            if '/compare/' in endpoint:
                return {'behind_by': 1}
            return {'parents': [{'sha': self.base}]}
        def pages(endpoint):
            if '/files?' in endpoint:
                return [[{'filename': 'contracts/api.json'}]]
            if '/statuses?' in endpoint:
                return [[{'context': 'gate/review', 'state': 'success', 'created_at': '2026-08-03T00:00:00Z'}]]
            return [{'workflow_runs': [{'id': 5, 'event': 'push', 'path': 'ci.yml', 'head_repository': {'full_name': 'example/repo'}}]}]
        original = metrics.run
        def command(*args):
            if args[:3] == ('gh', 'pr', 'list'):
                self.assertEqual(args[args.index('--base') + 1], 'trunk')
                return json.dumps([pr])
            return original(*args)
        with patch.object(metrics, 'run', side_effect=command), patch.object(metrics, 'gh', side_effect=api), patch.object(metrics, 'pages', side_effect=pages):
            result = metrics.collect(cfg, '2026-08-01', '2026-08-04')
        self.assertEqual(result['behind_main_at_merge'], 1)
        self.assertEqual(result['without_passing_review'], [1])
        self.assertEqual(result['failed_main_ci_runs'], 1)
        self.assertEqual(result['stop_rate'], 1)

    def test_followups_use_full_window_and_filter_main_ci(self):
        import os
        def commit_at(date, message):
            self.git('add', '.')
            with patch.dict(os.environ, {'GIT_AUTHOR_DATE': date, 'GIT_COMMITTER_DATE': date}):
                self.git('commit', '-qm', message)
            return self.git('rev-parse', 'HEAD')
        self.write('contracts/api.json', '{}')
        original_sha = commit_at('2026-08-02T12:00:00Z', 'Add API')
        self.write('contracts/api.json', '{"fixed":true}')
        fix_sha = commit_at('2026-08-03T12:00:00Z', 'fix: API')
        self.write('code.txt', 'reference-only fix')
        direct_sha = commit_at('2026-08-04T12:00:00Z', 'fix: regression #1')
        self.write('contracts/api.json', '{"late":true}')
        late_sha = commit_at('2026-08-17T12:00:00Z', 'fix: too late')
        self.git('branch', '-M', 'main')
        self.git('remote', 'add', 'origin', '.')
        self.git('fetch', '-q', 'origin', 'main')
        prs = [{'number': n, 'title': title, 'body': '', 'mergedAt': date, 'mergeCommit': {'oid': sha}, 'headRefOid': sha, 'author': {'login': 'app/dependabot'}} for n, title, date, sha in [(1, 'Add API', '2026-08-02T12:00:00Z', original_sha), (2, 'fix: API', '2026-08-03T12:00:00Z', fix_sha), (3, 'fix: too late', '2026-08-17T12:00:00Z', late_sha)]]
        def api(endpoint):
            if endpoint == 'repos/example/repo':
                return {'default_branch': 'main'}
            if '/compare/' in endpoint:
                return {'behind_by': 0}
            sha = endpoint.rsplit('/', 1)[-1]
            return {'parents': [{'sha': self.git('rev-parse', sha + '^')}]}
        def pages(endpoint):
            if '/files?' in endpoint:
                return [[{'filename': 'contracts/api.json'}]]
            if '/statuses?' in endpoint:
                return [[]]
            def run(event, path, repo='example/repo'):
                return {'event': event, 'path': path, 'head_repository': {'full_name': repo}}
            return [{'workflow_runs': [run('push', 'ci.yml'), run('push', 'deploy-server.yml'), run('pull_request', 'ci.yml'), run('push', 'ci.yml', 'fork/repo')]}]
        original = metrics.run
        def command(*args):
            if args[:3] == ('gh', 'pr', 'list'):
                self.assertEqual(args[args.index('--base') + 1], 'main')
                return json.dumps(prs)
            return original(*args)
        cfg = dict(self.cfg, repository='example/repo', base='origin/main', ci_workflows=['ci.yml'])
        with patch.object(metrics, 'run', side_effect=command), patch.object(metrics, 'gh', side_effect=api), patch.object(metrics, 'pages', side_effect=pages):
            result = metrics.collect(cfg, '2026-08-01', '2026-08-02')
        self.assertEqual(result['merged_prs'], 1)
        self.assertEqual(set(result['followup_fixes']['prs']['1']), {'PR #2', direct_sha})
        self.assertEqual(result['failed_main_ci_runs'], 1)
        self.assertEqual(result['stop_per_rule']['contract']['count'], 1)

    def test_last_orders_by_merge_time_and_counts_followups(self):
        from io import StringIO
        report = {'prs': [
            {'number': 99, 'merged_at': '2026-08-01', 'risk': {'tier': 'stop', 'reasons': [{'rule': 'old', 'tier': 'stop'}]}},
            {'number': 1, 'merged_at': '2026-08-03', 'risk': {'tier': 'show', 'reasons': []}},
            {'number': 2, 'merged_at': '2026-08-02', 'risk': {'tier': 'stop', 'reasons': [{'rule': 'contract', 'tier': 'stop'}, {'rule': 'contract', 'tier': 'stop'}]}},
        ], 'followup_fixes': {'prs': {'99': ['old fix'], '1': ['fix'], '2': ['fix']}}}
        args = argparse.Namespace(since='2026-08-01', until='2026-08-04', last=2)
        with patch.object(metrics, 'collect', return_value=report), patch('sys.stdout', new_callable=StringIO) as output:
            metrics.metrics(args, {})
        actual = json.loads(output.getvalue())['backtest']
        self.assertEqual(actual, {'count': 2, 'stop_rate': 0.5, 'stop_with_followups': 1, 'non_stop_with_followups': 1, 'per_rule': {'contract': {'count': 1, 'rate': 0.5}}})
        args.last = 4
        with patch.object(metrics, 'collect', return_value=report):
            with self.assertRaisesRegex(ValueError, 'Not enough PRs'):
                metrics.metrics(args, {})
