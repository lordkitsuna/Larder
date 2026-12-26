#!/usr/bin/env python3
"""Checks Rust projects against the shared standards. Needs Python 3.11 or newer.

  check_standards.py compare PROJECT...    is each project still the same as the master?
  check_standards.py approvals PROJECT     any unapproved dependency or unsafe code?
  check_standards.py baseline PROJECT      print a first standards.toml to review

`compare` needs the master files beside this script. `approvals` needs only the
project, so it can run in a pre-commit hook or CI. Exit code 1 means a problem.
"""
import re
import subprocess
import sys
import tomllib
from pathlib import Path

MASTER = Path(__file__).resolve().parent
BEGIN, END = "<!-- shared-rules:begin", "<!-- shared-rules:end -->"
UNSAFE = re.compile(r"\bunsafe\s*(?:\{|\(|fn\b|impl\b|extern\b|trait\b)|\b(?:allow|expect)\([^)]*\bunsafe_code\b")
DEPENDENCY_TABLES = ("dependencies", "dev-dependencies", "build-dependencies")


def load(path):
    return tomllib.loads(path.read_text(encoding="utf-8")) if path.exists() else {}


def tracked(project, pattern):
    """Tracked and new files, leaving out ignored and vendored ones."""
    command = ["git", "-C", str(project), "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", pattern]
    names = subprocess.run(command, capture_output=True, check=True).stdout.decode().split("\0")
    return sorted({n for n in names if n and "vendor" not in Path(n).parts and (project / n).is_file()})


def shared_block(text):
    start, end = text.find(BEGIN), text.find(END)
    return text[start:end + len(END)] if 0 <= start < end else None


def level(value):
    return value.get("level") if isinstance(value, dict) else value


def compare(project):
    problems = []
    recorded = load(project / "standards.toml").get("lints", {})

    style = project / "STYLE.md"
    if not style.exists() or style.read_bytes() != (MASTER / "STYLE.md").read_bytes():
        problems.append("STYLE.md differs from the master")

    agents = project / "AGENTS.md"
    block = shared_block(agents.read_text(encoding="utf-8")) if agents.exists() else None
    if block is None:
        problems.append("AGENTS.md has no shared-rules block")
    elif block != shared_block((MASTER / "AGENTS.shared.md").read_text(encoding="utf-8")):
        problems.append("AGENTS.md: the shared-rules block differs from the master")

    claude = project / "CLAUDE.md"
    if not claude.exists() or not re.search(r"^@(\./)?AGENTS\.md\s*$", claude.read_text(encoding="utf-8"), re.M):
        problems.append("CLAUDE.md does not import AGENTS.md (it needs the line @AGENTS.md)")

    wanted = load(MASTER / "lints.toml")["workspace"]["lints"]
    actual = load(project / "Cargo.toml").get("workspace", {}).get("lints", {})
    for tool, lints in wanted.items():
        for name, value in lints.items():
            has = level(actual.get(tool, {}).get(name))
            exception = recorded.get(name, {})
            expected = exception.get("level") if exception.get("reason") else level(value)
            if has != expected:
                problems.append(f"lint {name}: is {has or 'not set'}, should be {expected}")
    root = load(project / "Cargo.toml")
    for name in tracked(project, "*Cargo.toml"):
        manifest = root if name == "Cargo.toml" else load(project / name)
        if "package" in manifest and manifest.get("lints", {}).get("workspace") is not True:
            problems.append(f"{name}: does not opt in to the shared lints ([lints] workspace = true)")

    if load(project / "clippy.toml") != load(MASTER / "clippy.toml"):
        problems.append("clippy.toml differs from the master")

    deny = load(project / "deny.toml")
    if not deny:
        problems.append("deny.toml is missing")
    for table, keys in (load(MASTER / "deny.toml") if deny else {}).items():
        for key, value in keys.items():
            has = deny.get(table, {}).get(key)
            if key == "exceptions":  # a project may add its own
                same = all(item in (has or []) for item in value)
            else:
                same = key == "ignore" or has == value
            if not same:
                problems.append(f"deny.toml: [{table}] {key} differs from the master")
    for item in deny.get("advisories", {}).get("ignore", []):
        if not isinstance(item, dict) or not item.get("reason"):
            problems.append(f"deny.toml: ignored advisory without a reason: {item}")
    return problems


def dependencies(project):
    """Every outside crate named directly in a manifest."""
    found = {}
    for name in tracked(project, "*Cargo.toml"):
        manifest = load(project / name)
        tables = [manifest, manifest.get("workspace", {}), *manifest.get("target", {}).values()]
        for table in tables:
            for kind in DEPENDENCY_TABLES:
                for key, spec in table.get(kind, {}).items():
                    spec = spec if isinstance(spec, dict) else {}
                    if "path" not in spec and not spec.get("workspace"):
                        found.setdefault(spec.get("package", key), name)
        for source, crates in manifest.get("patch", {}).items():
            for key in crates:
                found.setdefault(f"patch:{key}", f"{name} [patch.{source}]")
    return found


def unsafe_counts(project):
    counts = {}
    for name in tracked(project, "*.rs"):
        lines = (project / name).read_text(encoding="utf-8", errors="replace").splitlines()
        count = sum(len(UNSAFE.findall(line.split("//")[0])) for line in lines)
        if count:
            counts[name] = count
    return counts


def approvals(project):
    path = project / "standards.toml"
    if not path.exists():
        return ["standards.toml is missing (make one with: baseline)"]
    config = load(path)
    approved = set(config.get("dependencies", {}).get("approved", []))
    allowed = config.get("unsafe", {}).get("approved", {})
    problems = [f"unapproved dependency: {crate} ({where})"
                for crate, where in sorted(dependencies(project).items()) if crate not in approved]
    for name, count in unsafe_counts(project).items():
        if count > allowed.get(name, 0):
            problems.append(f"unapproved unsafe code: {name} has {count}, approved {allowed.get(name, 0)}")
    return problems


def baseline(project):
    print("# What the maintainer has approved. An agent changes this file only after an\n"
          "# explicit yes, and says so in the commit message.\n\n[dependencies]\napproved = [")
    for crate in sorted(dependencies(project)):
        print(f'    "{crate}",')
    print("]\n\n# Uses of unsafe code per file.\n[unsafe.approved]")
    for name, count in unsafe_counts(project).items():
        print(f'"{name}" = {count}')
    print("\n# Shared lints this project sets differently, for example:\n"
          '# [lints.unsafe_code]\n# level = "deny"\n# reason = "why"')


def main():
    arguments = sys.argv[1:]
    commands = {"compare": compare, "approvals": approvals, "baseline": baseline}
    if len(arguments) < 2 or arguments[0] not in commands:
        sys.exit(__doc__)
    if arguments[0] != "compare" and len(arguments) != 2:
        sys.exit(__doc__)
    failed = False
    for name in arguments[1:]:
        project = Path(name).resolve()
        if not (project / "Cargo.toml").exists():
            sys.exit(f"{name}: no Cargo.toml here")
        if arguments[0] == "baseline":
            baseline(project)
            continue
        problems = commands[arguments[0]](project)
        failed = failed or bool(problems)
        print(f"{project.name}: {'OK' if not problems else f'{len(problems)} problem(s)'}")
        for problem in problems:
            print(f"  - {problem}")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
