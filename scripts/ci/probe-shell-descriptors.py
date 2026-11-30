#!/usr/bin/env python3
"""Small, read-only native shell probe using only synthetic startup files."""
import json
from pathlib import Path
import subprocess
import tempfile

COMMAND = "printf 'probe-stdout\\n'; printf 'probe-stderr\\n' >&2; exit 7"
LAUNCHERS = (
    ("sh-separate-8-9", "/bin/sh", 8, 9, False),
    ("sh-inline-8-9", "/bin/sh", 8, 9, True),
    # Apple's interactive login Bash explicitly closes inherited FDs 3..19.
    # The outer noninteractive Bash can preserve descriptors above that range.
    ("bash-separate-20-21", "/bin/bash", 20, 21, False),
    ("bash-inline-20-21", "/bin/bash", 20, 21, True),
)


def wrappers(out, err):
    restore = f"1>&{out} 2>&{err}"
    close = f"{out}>&- {err}>&-"
    return {
        "baseline": COMMAND,
        "direct-backups": f"printf 'probe-stdout\\n' >&{out}; printf 'probe-stderr\\n' >&{err}; exit 7",
        "exec-close": f"exec {restore} {close}\n" + COMMAND,
        "exec-split-close": f"exec {restore}\nexec {close}\n" + COMMAND,
        "block-close": "{\n" + COMMAND + f"\n}} {restore} {close}",
        "zsh-dynamic-close": f"exec {restore}\n__solar_out={out}; __solar_err={err}\nexec {{__solar_out}}>&- {{__solar_err}}>&-\n" + COMMAND,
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
                for launcher, executable, out, err, inline in LAUNCHERS:
                    bootstrap = f'exec "$@" {out}>&1 {err}>&2' if inline else f'exec {out}>&1 {err}>&2\nexec "$@"'
                    for name, wrapper in wrappers(out, err).items():
                        argv = [executable, "-c", bootstrap, "solar-capture", shell, "-i", "-l", "-c", wrapper, "solar"]
                        if sandbox:
                            argv = ["/usr/bin/sandbox-exec", "-p", "(version 1)(allow default)", *argv]
                        record = {"shell": shell, "startup_redirect": redirected, "sandbox": sandbox, "launcher": launcher, "wrapper": name}
                        try:
                            result = subprocess.run(argv, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=5)
                            record.update(code=result.returncode, stdout=result.stdout, stderr=result.stderr)
                        except subprocess.TimeoutExpired:
                            record["timeout"] = True
                        print(json.dumps(record), flush=True)
