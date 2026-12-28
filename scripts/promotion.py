"""Find verified Gitea builds by source tree, independent of the merge SHA."""
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile
from datetime import datetime, timedelta, timezone
from pathlib import Path
from urllib.request import Request, urlopen


def git(*args, root='.'):
    return subprocess.check_output(['git', *args], cwd=root, text=True).strip()


def version(root='.'):
    base = Path(root, 'VERSION').read_text().strip()
    if not re.fullmatch(r'v[0-9]+\.[0-9]+', base):
        raise ValueError('VERSION must be vMAJOR.MINOR')
    first = git('log', '--first-parent', '-1', '--format=%H', '--', 'VERSION', root=root)
    if not first or git('rev-parse', '--is-shallow-repository', root=root) != 'false':
        raise ValueError('Missing full version history')
    patch = git('rev-list', '--first-parent', '--count', first + '..HEAD', root=root)
    return base if patch == '0' else f'{base}.{patch}'


def eligible(run, repo, now):
    branch = run['head_branch']
    return (run['event'] == 'push' and branch and branch != 'main'
            and run['path'] == f'build.yaml@refs/heads/{branch}'
            and run['repository']['full_name'].lower() == repo.lower()
            and run['status'] == 'completed' and run['conclusion'] == 'success'
            and re.fullmatch('[0-9a-f]{40}', run['head_sha']) is not None
            and now - timedelta(days=7) < datetime.fromisoformat(
                run['created_at'].replace('Z', '+00:00')) <= now)


def unpack(archive, dest, source_tree, target_tree):
    if source_tree != target_tree:
        return False
    with zipfile.ZipFile(archive) as z, tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        if sorted(z.namelist()) != ['candidate.oci', 'candidate.sha256']:
            return False
        if z.getinfo('candidate.sha256').file_size > 128 or z.getinfo('candidate.oci').file_size > 512 << 20:
            return False
        image = Path(tmp, 'image')
        digest = hashlib.sha256()
        with z.open('candidate.oci') as data, image.open('wb') as out:
            while chunk := data.read(1024 * 1024):
                digest.update(chunk)
                out.write(chunk)
        if digest.hexdigest().encode() != z.read('candidate.sha256').strip():
            return False
        image.replace(dest)
        return True


def candidates(api, second_parent):
    # Ordinary merges have a direct link to the feature build, even when the
    # instance restricts listing Actions runs or the branch has been deleted.
    seen = set()
    if second_parent:
        try:
            statuses = api(f'commits/{second_parent}/status')['statuses'] or []
            for status in statuses:
                match = re.search(r'/actions/runs/(\d+)/jobs/\d+$', status.get('target_url') or '')
                if match and status['status'] == 'success':
                    run = api(f'actions/runs/{match[1]}')
                    if run['head_sha'] == second_parent:
                        seen.add(run['id'])
                        yield run
        except (OSError, ValueError, KeyError):
            print('Parent build unavailable; looking for other matching builds')
    runs = api('actions/runs?status=success&limit=50')['workflow_runs'] or []
    for run in sorted(runs, key=lambda r: r['id'], reverse=True):
        if run['id'] not in seen:
            yield run


def restore(dest):
    repo = os.environ['GITHUB_REPOSITORY']
    server = os.environ['GITHUB_SERVER_URL'].rstrip('/')
    target = git('rev-parse', 'HEAD^{tree}')
    now = datetime.now(timezone.utc)

    def api(path):
        request = Request(f'{server}/api/v1/repos/{repo}/{path}')
        if os.environ.get('ACTIONS_TOKEN'):
            request.add_unredirected_header('Authorization', 'token ' + os.environ['ACTIONS_TOKEN'])
        with urlopen(request, timeout=15) as response:
            return json.load(response)

    # Gitea's REST artifact listing only exposes v4. The runner uses v3,
    # so look up successful runs and use the run-scoped ZIP download route.
    parents = git('show', '-s', '--format=%P', 'HEAD').split()
    for run in candidates(api, parents[1] if len(parents) > 1 else None):
        if not eligible(run, repo, now):
            continue
        try:
            sha = run['head_sha']
            # A squash merge can make the original commit unreachable locally.
            commit = api(f'git/commits/{sha}')
            tree = commit['commit']['tree']['sha']
            if tree != target or commit['sha'] != sha:
                continue
            run_id = int(run['id'])
            url = f'{server}/{repo}/actions/runs/{run_id}/artifacts/bucket-{target}'
            with tempfile.TemporaryFile() as archive, urlopen(url, timeout=90) as response:
                shutil.copyfileobj(response, archive)
                if unpack(archive, dest, tree, target):
                    print(f'Restored verified tree {target} from run {run_id}')
                    return True
        except (OSError, ValueError, KeyError, zipfile.BadZipFile) as error:
            print(f'Candidate unavailable ({type(error).__name__}); trying next run')
    return False


if __name__ == '__main__':
    if sys.argv[1:] == ['version']:
        print(version())
    elif sys.argv[1:] == ['restore']:
        try:
            found = restore(Path('candidate.oci'))
        except (OSError, ValueError, KeyError) as error:
            print(f'Candidate lookup unavailable ({type(error).__name__})')
            found = False
        sys.exit(0 if found else 1)
    else:
        sys.exit('Expected version or restore')
