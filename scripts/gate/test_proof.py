import argparse
import json
from pathlib import Path
import unittest
from unittest.mock import patch

from git_fixture import GitRepoFixture
import proof


class ProofTests(GitRepoFixture, unittest.TestCase):
    def test_review_fails_unresolved_high_and_refuses_same_model(self):
        path = Path('findings.json')
        sha = self.git('rev-parse', 'HEAD')
        path.write_text(json.dumps({'head': sha, 'weakens_checks': 'no', 'findings': [{'severity': 'high', 'resolved': False}]}))
        args = argparse.Namespace(findings=str(path), verdict='pass', reviewer='review-model', owner_approved=None)
        proof.state_path().write_text(json.dumps({'author_model': 'author-model'}))
        with patch.object(proof, 'gh') as api:
            proof.review(args, {'repository': 'example/repo'})
            self.assertEqual(api.call_args.args[2]['state'], 'failure')
            self.assertEqual(api.call_args.args[2]['description'], 'fail: review-model, 1 open')
        args.reviewer = 'AUTHOR-MODEL'
        with self.assertRaisesRegex(ValueError, 'differ'):
            proof.review(args, {'repository': 'example/repo'})
        args.reviewer = 'other'
        path.write_text(json.dumps({'head': 'stale', 'findings': []}))
        with self.assertRaisesRegex(ValueError, 'head SHA'):
            proof.review(args, {'repository': 'example/repo'})

    def test_only_prose_that_agents_do_not_act_on_passes_without_a_review(self):
        cfg = {'repository': 'example/repo', 'base': self.base}
        self.write('docs/guide.md', 'text')
        self.commit()
        with patch.object(proof, 'gh') as api:
            proof.docs_only(cfg)
        self.assertEqual((api.call_args.args[2]['state'], api.call_args.args[2]['context']), ('success', 'gate/review'))
        for path in ['AGENTS.md', '.agents/skills/x/SKILL.md', 'code.txt']:
            self.write(path, 'changed')
            self.commit()
            with patch.object(proof, 'gh') as api, self.assertRaisesRegex(ValueError, path):
                proof.docs_only(cfg)
            api.assert_not_called()
            self.git('reset', '-q', '--hard', 'HEAD~1')

    def test_a_passing_review_says_if_a_check_gets_weaker_and_yes_waits_for_the_owner(self):
        path, sha = Path('findings.json'), self.git('rev-parse', 'HEAD')

        def post(answer, owner=None):
            path.write_text(json.dumps({'head': sha, 'findings': [], **answer}))
            args = argparse.Namespace(findings=str(path), verdict='pass', reviewer='review-model', owner_approved=owner)
            with patch.object(proof, 'gh') as api:
                proof.review(args, {'repository': 'example/repo'})
            return api.call_args.args[2]['state']
        for answer in [{}, {'weakens_checks': 'yes'}, {'weakens_checks': 'maybe'}, {'weakens_checks': 'yes: removes tests'}, {'weakens_checks': 'yes: web.yml:12-14'}]:
            with self.assertRaisesRegex(ValueError, 'remove, skip or weaken'):
                post(answer)
        weaker = {'weakens_checks': 'yes: .github/workflows/web.yml:12 stops running the browser tests'}
        self.assertEqual(post({'weakens_checks': 'no'}), 'success')
        self.assertEqual(post(weaker), 'pending')
        self.assertEqual(post(weaker, owner=' '), 'pending')
        self.assertEqual(post(weaker, owner='yes, drop them'), 'success')
