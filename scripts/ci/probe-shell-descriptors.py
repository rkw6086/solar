#!/usr/bin/env python3
"""Small, read-only native shell probe using only synthetic startup files."""
import json
from pathlib import Path
import subprocess
import tempfile

COMMAND = "printf 'probe-stdout\\n'; printf 'probe-stderr\\n' >&2; exit 7"
WRAPPERS = {
    "baseline": COMMAND,
    "direct-backups": "printf 'probe-stdout\\n' >&8; printf 'probe-stderr\\n' >&9; exit 7",
    "exec-close": "exec 1>&8 2>&9 8>&- 9>&-\n" + COMMAND,
    "command-exec-close": "command exec 1>&8 2>&9 8>&- 9>&-\n" + COMMAND,
    "builtin-exec-close": "builtin exec 1>&8 2>&9 8>&- 9>&-\n" + COMMAND,
    "exec-split-close": "exec 1>&8 2>&9\nexec 8>&- 9>&-\n" + COMMAND,
    "block-close": "{\n" + COMMAND + "\n} 1>&8 2>&9 8>&- 9>&-",
    "block-keep": "{\n" + COMMAND + "\n} 1>&8 2>&9",
    "block-close-inside": "{\nexec 8>&- 9>&-\n" + COMMAND + "\n} 1>&8 2>&9",
}

with tempfile.TemporaryDirectory(prefix="solar-fd-probe-") as root:
    home = Path(root)
    for redirected in (False, True):
        startup = "exec >/dev/null 2>&1\n" if redirected else ""
        for name in (".profile", ".bash_profile", ".zshrc", ".zprofile"):
            (home / name).write_text(startup)
        for shell in ("/bin/sh", "/bin/bash", "/bin/zsh"):
            if not Path(shell).is_file():
                continue
            env = {"HOME": str(home), "ZDOTDIR": str(home), "PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "TERM": "dumb", "SHELL": shell}
            for sandbox in (False, True):
                for name, wrapper in WRAPPERS.items():
                    argv = ["/bin/sh", "-c", 'exec 8>&1 9>&2\nexec "$@"', "solar-capture", shell, "-i", "-l", "-c", wrapper, "solar"]
                    if sandbox:
                        argv = ["/usr/bin/sandbox-exec", "-p", "(version 1)(allow default)", *argv]
                    try:
                        result = subprocess.run(argv, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=5)
                        record = {"shell": shell, "startup_redirect": redirected, "sandbox": sandbox, "wrapper": name, "code": result.returncode, "stdout": result.stdout, "stderr": result.stderr}
                    except subprocess.TimeoutExpired:
                        record = {"shell": shell, "startup_redirect": redirected, "sandbox": sandbox, "wrapper": name, "timeout": True}
                    print(json.dumps(record), flush=True)
