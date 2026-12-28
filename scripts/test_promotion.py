import io
import subprocess
import tempfile
import unittest
import zipfile
from pathlib import Path

import promotion


class ReleaseTests(unittest.TestCase):
    def test_number_counts_first_parent_not_feature_commits_or_reruns(self):
        with tempfile.TemporaryDirectory() as root:
            def git(*args):
                subprocess.run(['git', '-c', 'user.name=CI', '-c', 'user.email=ci@example.org', *args],
                               cwd=root, check=True, capture_output=True)
            git('init', '-b', 'main')
            Path(root, 'VERSION').write_text('v0.5\n')
            git('add', 'VERSION')
            git('commit', '-m', 'first release')
            self.assertEqual(promotion.version(root), 'v0.5')
            git('switch', '-c', 'topic')
            for _ in range(3):
                git('commit', '--allow-empty', '-m', 'feature')
            git('switch', 'main')
            git('merge', '--no-ff', 'topic', '-m', 'merge')
            for _ in range(2):
                self.assertEqual(promotion.version(root), 'v0.5.1')
            git('commit', '--allow-empty', '-m', 'next')
            self.assertEqual(promotion.version(root), 'v0.5.2')

    def test_only_successful_recent_same_repo_branch_builds(self):
        from datetime import datetime, timezone
        now = datetime.now(timezone.utc)
        run = dict(id=11, repository={'full_name': 'Galgathor/bucket'}, event='push',
                   path='build.yaml@refs/heads/feat/one', head_branch='feat/one',
                   status='completed', conclusion='success', head_sha='a' * 40,
                   created_at=now.isoformat())
        def eligible(**changes):
            return promotion.eligible({**run, **changes}, 'Galgathor/bucket', now)
        self.assertTrue(eligible())
        for change in [dict(conclusion='failure'), dict(status='in_progress'),
                       dict(repository={'full_name':'other/bucket'}), dict(head_branch='main'),
                       dict(path='other.yaml@refs/heads/feat/one'), dict(event='pull_request'),
                       dict(created_at='2020-01-01T00:00:00Z')]:
            self.assertFalse(eligible(**change))

    def test_merge_uses_successful_parent_run_before_listing_other_runs(self):
        from unittest.mock import Mock
        api = Mock(side_effect=[{'statuses': [
            {'status': 'failure', 'target_url': '/owner/bucket/actions/runs/11/jobs/13'},
            {'status': 'success', 'target_url': '/owner/bucket/actions/runs/12/jobs/14'}
        ]}, {'id': 12, 'head_sha': 'a' * 40}])
        runs = promotion.candidates(api, 'a' * 40)
        self.assertEqual(next(runs)['id'], 12)
        self.assertEqual(api.call_count, 2)

    def test_only_restore_matching_tree_and_untampered_archive(self):
        import hashlib
        data = b'example image bytes'
        checksum = hashlib.sha256(data).hexdigest()
        tree = 'a' * 40
        with tempfile.TemporaryDirectory() as root:
            dest = Path(root, 'verified.oci')
            for source, payload, expected in [(tree, data + b'!', False), ('b'*40, data, False),
                                              (tree, data, True)]:
                buf = io.BytesIO()
                with zipfile.ZipFile(buf, 'w') as z:
                    z.writestr('candidate.oci', payload)
                    z.writestr('candidate.sha256', checksum)
                self.assertEqual(promotion.unpack(buf, dest, source, tree), expected)
                self.assertEqual(dest.exists(), expected)
            self.assertEqual(dest.read_bytes(), data)
