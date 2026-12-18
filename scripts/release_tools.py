#!/usr/bin/env python3
"""Shared helpers for the release and engine-factory Python scripts.

The module intentionally depends on the standard library only and requires
Python 3.11 or newer. Every helper raises :class:`ReleaseError` (carrying an
exit code) instead of printing to stderr, so callers decide how to report the
failure. Scripts wrap their entry point with :func:`run` to keep exit codes
uniform:

* ``0`` (:data:`EXIT_OK`) - success;
* ``1`` (:data:`EXIT_ERROR`) - runtime failure (I/O, malformed input, empty
  build output);
* ``2`` (:data:`EXIT_USAGE`) - bad arguments, missing environment variables.

Keeping a single implementation here removes the three copies of the SHA-256
loop and the two independent ``<prefix>-<channel>-<sha>`` engine id builders.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import logging
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from collections.abc import Callable
from pathlib import Path
from typing import Any, NamedTuple, NoReturn

LOGGER = logging.getLogger("release_tools")

EXIT_OK = 0
EXIT_ERROR = 1
EXIT_USAGE = 2

#: Hash chunk size used when streaming files (1 MiB).
CHUNK_SIZE = 1024 * 1024

#: Channels understood by the launcher's ``Channel`` enum.
CHANNELS: tuple[str, ...] = ("master", "development", "patched")

#: Engine id prefix -> ``HostOs`` value used by the launcher contracts.
OS_PREFIXES: dict[str, str] = {"win64": "windows", "linux64": "linux"}

#: Release-wide engine constants shared by every script (D-9).
ENGINE_META_FILE = "engine-meta.toml"

#: Values used by the E2E fixtures and local release harnesses (PY-18/PY-24).
FIXTURE_ARCHIVE_URL = "https://example.invalid/engine.tar.zst"
FIXTURE_SUPPORTED_MACOS_RANGE = "26.4+"

#: Upstream repository that provides the bundled ``reims-util`` helper.
REIMS_UTIL_REPO = "https://github.com/steelbrain/reims-util.git"

#: Environment variable that points at an alternative ``engine-meta.toml``.
ENGINE_META_ENV = "REIMS_ENGINE_META"

_PREFIX_RE = re.compile(r"^[a-z][a-z0-9_]*$")
# MSYS2/Cygwin drive paths: /c/Users/... and /cygdrive/c/Users/...
_MSYS_DRIVE_RE = re.compile(r"^/(?:cygdrive/)?([A-Za-z])(/.*)?$")
# Dotted-numeric launcher versions: 1..=4 numeric components, canonical form
# without a ``v`` prefix (the Rust contract rejects anything else).
_MIN_LAUNCHER_VERSION_RE = re.compile(r"^[0-9]+(?:\.[0-9]+){0,3}$")
_U32_MAX = 4_294_967_295
# UTC build ids are compact ISO timestamps: 20261202T180000Z. They sort
# chronologically, so a later build is always newer than an earlier one.
_BUILD_ID_RE = re.compile(r"^[0-9]{8}T[0-9]{6}Z$")
# Archives published before timestamp ids used a git SHA; keep reading them.
_LEGACY_REVISION_RE = re.compile(r"^[0-9a-f]{7,64}$")
_HEREDOC_DELIMITER = "RELEASE_TOOLS_EOF"


class ReleaseError(Exception):
    """A release-script failure that maps onto a process exit code.

    Args:
        message: Human-readable description of the failure.
        code: Exit code the caller should use when reporting the error.
    """

    def __init__(self, message: str, code: int = EXIT_ERROR) -> None:
        super().__init__(message)
        self.code = code


class EngineId(NamedTuple):
    """Parsed ``<prefix>-<channel>-<build-id>`` engine identifier."""

    prefix: str
    channel: str
    build: str

    @property
    def os_name(self) -> str:
        """Returns the launcher ``HostOs`` string for the id prefix."""
        return OS_PREFIXES[self.prefix]

    @property
    def is_timestamp(self) -> bool:
        """Whether the id carries a readable UTC build time."""
        return bool(_BUILD_ID_RE.match(self.build))

    def __str__(self) -> str:
        """Returns the canonical ``<prefix>-<channel>-<build-id>`` form."""
        return f"{self.prefix}-{self.channel}-{self.build}"


def configure_logging(level: int = logging.INFO) -> None:
    """Configures the root logger once, for scripts that log diagnostics."""
    logging.basicConfig(level=level, format="%(levelname)s: %(message)s")


def run(main: Callable[[], int | None]) -> NoReturn:
    """Executes ``main`` and terminates the process with a well-defined code.

    ``ReleaseError`` is reported as a single log line instead of a traceback.
    Operating-system and value errors (unreadable input, malformed data) also
    map to :data:`EXIT_ERROR` so every script keeps the same exit-code contract
    (PY-23). Any other exception keeps its traceback so unexpected bugs stay
    visible.
    """
    try:
        code = main()
    except ReleaseError as error:
        LOGGER.error("%s", error)
        raise SystemExit(error.code) from None
    except (OSError, ValueError) as error:
        LOGGER.error("%s: %s", type(error).__name__, error)
        raise SystemExit(EXIT_ERROR) from None
    raise SystemExit(EXIT_OK if code is None else code)


def sha256_file(path: str | os.PathLike[str]) -> str:
    """Returns the lowercase hexadecimal SHA-256 digest of ``path``.

    The file is streamed in :data:`CHUNK_SIZE` blocks so multi-hundred-megabyte
    engine archives do not have to be buffered in memory.

    Raises:
        ReleaseError: if the file cannot be opened or read.
    """
    digest = hashlib.sha256()
    try:
        with open(path, "rb") as handle:
            for chunk in iter(lambda: handle.read(CHUNK_SIZE), b""):
                digest.update(chunk)
    except OSError as error:
        raise ReleaseError(f"cannot hash {path}: {error}") from error
    return digest.hexdigest()


def atomic_write_json(path: str | os.PathLike[str], payload: Any) -> Path:
    """Serialises ``payload`` as pretty JSON and replaces ``path`` atomically.

    The JSON layout (``indent=2`` plus a trailing newline) matches what the
    scripts previously produced with ``json.dumps(...) + "\\n"``. The data is
    written to a temporary file in the destination directory and moved into
    place with :func:`os.replace`, so readers never observe a partial file.

    Args:
        path: Destination file; missing parent directories are created.
        payload: Any JSON-serialisable object.

    Returns:
        The resolved destination path.

    Raises:
        ReleaseError: if the destination cannot be written.
    """
    target = Path(path)
    temporary: str | None = None
    try:
        target.parent.mkdir(parents=True, exist_ok=True)
        descriptor, temporary = tempfile.mkstemp(
            dir=target.parent, prefix=f".{target.name}.", suffix=".tmp"
        )
        with os.fdopen(descriptor, "w", encoding="utf-8") as handle:
            json.dump(payload, handle, indent=2)
            handle.write("\n")
        os.replace(temporary, target)
        temporary = None
    except OSError as error:
        raise ReleaseError(f"cannot write {target}: {error}") from error
    finally:
        if temporary is not None:
            try:
                os.unlink(temporary)
            except OSError:
                pass
    return target


def atomic_write_text(path: str | os.PathLike[str], text: str) -> Path:
    """Writes ``text`` to ``path`` atomically (PY-06, PY-13).

    The content is written to a temporary file next to the destination and moved
    into place with :func:`os.replace`, so a crash never leaves a truncated
    report or changelog behind.

    Raises:
        ReleaseError: if the destination cannot be written.
    """
    target = Path(path)
    temporary: str | None = None
    try:
        target.parent.mkdir(parents=True, exist_ok=True)
        descriptor, temporary = tempfile.mkstemp(
            dir=target.parent, prefix=f".{target.name}.", suffix=".tmp"
        )
        with os.fdopen(descriptor, "w", encoding="utf-8", newline="") as handle:
            handle.write(text)
        os.replace(temporary, target)
        temporary = None
    except OSError as error:
        raise ReleaseError(f"cannot write {target}: {error}") from error
    finally:
        if temporary is not None:
            try:
                os.unlink(temporary)
            except OSError:
                pass
    return target


def engine_meta_path() -> Path:
    """Returns the path of the release-wide ``engine-meta.toml``.

    ``REIMS_ENGINE_META`` overrides the lookup (tests, out-of-tree runs);
    otherwise the file lives at the repository root.

    Raises:
        ReleaseError: when the file does not exist.
    """
    override = os.environ.get(ENGINE_META_ENV)
    path = Path(override).resolve() if override else repo_root() / ENGINE_META_FILE
    if not path.is_file():
        raise ReleaseError(f"{path} is missing; it holds abi_version/supported_macos_range")
    return path


def is_valid_min_launcher_version(value: Any) -> bool:
    """Whether ``value`` is a well-formed ``min_launcher_version``.

    Mirrors the launcher contract: 1..=4 dotted numeric components, no
    empties, no ``v`` prefix, no component overflowing ``u32``.
    """
    if not isinstance(value, str) or not _MIN_LAUNCHER_VERSION_RE.match(value):
        return False
    try:
        return all(int(part) <= _U32_MAX for part in value.split("."))
    except ValueError:
        return False


def validate_min_launcher_version(value: str) -> str:
    """Returns ``value`` when it is a valid ``min_launcher_version``.

    Raises:
        ReleaseError: when the value is malformed.
    """
    if not is_valid_min_launcher_version(value):
        raise ReleaseError(
            f"invalid min_launcher_version {value!r}; expected a dotted-numeric "
            "version without a 'v' prefix (for example '0.6.0')"
        )
    return value


def load_engine_meta(path: str | os.PathLike[str] | None = None) -> dict[str, Any]:
    """Loads and validates the shared engine constants (D-9).

    Args:
        path: Explicit file; defaults to :func:`engine_meta_path`.

    Returns:
        ``{"abi_version": int, "supported_macos_range": str,
        "min_launcher_version": str | None}``; the launcher minimum is
        ``None`` when the file does not carry the optional key.

    Raises:
        ReleaseError: when the file is missing, unparsable or inconsistent.
    """
    source = Path(path).resolve() if path is not None else engine_meta_path()
    try:
        with source.open("rb") as handle:
            meta = tomllib.load(handle)
    except OSError as error:
        raise ReleaseError(f"cannot read {source}: {error}") from error
    except tomllib.TOMLDecodeError as error:
        raise ReleaseError(f"{source} is not valid TOML: {error}") from error
    schema = meta.get("schema_version", 1)
    if schema != 1:
        raise ReleaseError(f"{source}: unsupported schema_version {schema!r}")
    abi_version = meta.get("abi_version")
    if not isinstance(abi_version, int) or isinstance(abi_version, bool) or abi_version < 1:
        raise ReleaseError(f"{source}: abi_version must be a positive integer")
    supported = meta.get("supported_macos_range")
    if not isinstance(supported, str) or not supported.strip():
        raise ReleaseError(f"{source}: supported_macos_range must be a non-empty string")
    min_launcher_version = meta.get("min_launcher_version")
    if min_launcher_version is not None and not is_valid_min_launcher_version(min_launcher_version):
        raise ReleaseError(
            f"{source}: min_launcher_version must be a dotted-numeric version "
            "without a 'v' prefix (for example '0.6.0')"
        )
    return {
        "abi_version": abi_version,
        "supported_macos_range": supported,
        "min_launcher_version": min_launcher_version,
    }


def require_env(name: str) -> str:
    """Returns the value of ``name`` or fails with :data:`EXIT_USAGE`.

    Raises:
        ReleaseError: when the variable is unset or empty.
    """
    value = os.environ.get(name)
    if value is None or value == "":
        raise ReleaseError(f"{name} is required", EXIT_USAGE)
    return value


def engine_id(prefix: str, channel: str, build_id: str) -> str:
    """Builds the canonical ``<prefix>-<channel>-<build-id>`` engine identifier.

    The build id is a UTC timestamp such as ``20261202T180000Z``. This is the
    single source of truth shared by ``generate-manifest.sh``, ``pack.sh`` and
    ``make_index.py``; the archive name, ``manifest.engine_id`` and index
    entries therefore cannot drift apart.

    Raises:
        ReleaseError: on an empty or malformed component.
    """
    if not _PREFIX_RE.match(prefix):
        raise ReleaseError(f"invalid engine prefix: {prefix!r}", EXIT_USAGE)
    if channel not in CHANNELS:
        raise ReleaseError(
            f"invalid channel {channel!r}; expected one of {', '.join(CHANNELS)}",
            EXIT_USAGE,
        )
    if not _BUILD_ID_RE.match(build_id):
        raise ReleaseError(f"invalid engine build id: {build_id!r}", EXIT_USAGE)
    return f"{prefix}-{channel}-{build_id}"


def parse_engine_id(value: str) -> EngineId:
    """Splits ``<prefix>-<channel>-<build-id>`` into an :class:`EngineId`.

    Timestamp ids are preferred. Legacy SHA ids from earlier releases stay
    readable so their archives remain in a cumulative index. The prefix must
    be known (see :data:`OS_PREFIXES`) and the channel one of
    :data:`CHANNELS`; anything else is rejected instead of being silently
    labelled ``linux``/``master``.

    Raises:
        ReleaseError: when ``value`` is not a well-formed engine identifier.
    """
    parts = value.split("-")
    if len(parts) != 3:
        raise ReleaseError(f"not an engine id: {value!r}")
    prefix, channel, build = parts
    if prefix not in OS_PREFIXES:
        raise ReleaseError(
            f"unknown engine prefix {prefix!r} in {value!r}; "
            f"expected one of {', '.join(sorted(OS_PREFIXES))}"
        )
    if channel not in CHANNELS:
        raise ReleaseError(
            f"unknown channel {channel!r} in {value!r}; "
            f"expected one of {', '.join(CHANNELS)}"
        )
    if not (_BUILD_ID_RE.match(build) or _LEGACY_REVISION_RE.match(build)):
        raise ReleaseError(f"invalid engine build id {build!r} in {value!r}")
    return EngineId(prefix=prefix, channel=channel, build=build)


def github_output(key: str, value: str) -> bool:
    """Appends a step output for GitHub Actions to ``$GITHUB_OUTPUT``.

    The helper is safe to call outside CI: when the variable is unset or empty
    nothing happens and ``False`` is returned. Under MSYS2/Cygwin the path may
    be a POSIX path that the Windows Python interpreter cannot open, so it is
    translated with ``cygpath`` when required. Values containing newlines are
    written with the heredoc form understood by the Actions toolkit.

    Args:
        key: Output name; must not contain ``=`` or newlines.
        value: Output value; embedded newlines are supported.

    Returns:
        ``True`` when the output was written.

    Raises:
        ReleaseError: on an invalid key or an unwritable output file.
    """
    if not key or "=" in key or "\n" in key or "\r" in key:
        raise ReleaseError(f"invalid output key: {key!r}", EXIT_USAGE)
    raw = os.environ.get("GITHUB_OUTPUT", "").strip()
    if not raw:
        return False
    path = _native_path(raw)
    try:
        with open(path, "a", encoding="utf-8") as handle:
            if "\n" in value or "\r" in value:
                handle.write(f"{key}<<{_HEREDOC_DELIMITER}\n{value}\n{_HEREDOC_DELIMITER}\n")
            else:
                handle.write(f"{key}={value}\n")
    except OSError as error:
        raise ReleaseError(f"cannot write GITHUB_OUTPUT {raw}: {error}") from error
    return True


def repo_root(start: str | os.PathLike[str] | None = None) -> Path:
    """Returns the repository root that contains this module.

    ``REIMS_REPO_ROOT`` overrides the search, which keeps local runs and tests
    independent of the current working directory. Otherwise the directories
    above ``start`` (by default this file's directory) are walked until one
    with ``.git`` and ``Cargo.toml`` is found, falling back to a directory that
    only has ``Cargo.toml``.

    Raises:
        ReleaseError: when no repository root can be located.
    """
    override = os.environ.get("REIMS_REPO_ROOT")
    if override:
        return Path(override).resolve()
    current = Path(start).resolve() if start is not None else Path(__file__).resolve().parent
    candidates = (current, *current.parents)
    for candidate in candidates:
        if (candidate / ".git").exists() and (candidate / "Cargo.toml").is_file():
            return candidate
    for candidate in candidates:
        if (candidate / "Cargo.toml").is_file():
            return candidate
    raise ReleaseError(f"cannot locate the repository root from {current}")


def msys_to_native(raw: str) -> str | None:
    """Returns the Windows spelling of an MSYS2/Cygwin path, or ``None``.

    ``/c/Users/ada`` and ``/cygdrive/c/Users/ada`` both become
    ``C:\\Users\\ada``. Pure string work: the caller still checks that the
    result exists, so a path that merely looks like an MSYS path is never
    trusted blindly. Non-Windows hosts get the same translation (the
    function is host-independent), but nothing calls it there.
    """
    match = _MSYS_DRIVE_RE.match(raw)
    if match is None:
        return None
    drive, rest = match.group(1).upper(), match.group(2) or ""
    native_rest = rest.replace("/", "\\")
    return f"{drive}:{native_rest}"


def _native_path(raw: str) -> str:
    """Translates an MSYS2/Cygwin path into one the host Python can open."""
    if os.path.exists(raw):
        return raw
    translated = msys_to_native(raw)
    if translated is not None and os.path.exists(translated):
        return translated
    cygpath = shutil.which("cygpath")
    if cygpath is None:
        return raw
    for flag in ("-w", "-u"):
        try:
            result = subprocess.run(
                (cygpath, flag, raw),
                capture_output=True,
                text=True,
                check=False,
                timeout=10,
            )
        except (OSError, subprocess.SubprocessError):
            continue
        converted = result.stdout.strip()
        if converted and os.path.exists(converted):
            return converted
    return raw


def main(argv: list[str] | None = None) -> int:
    """Prints the helpers and the shared engine constants (smoke test).

    ``release_tools.py meta --key abi_version`` prints a single value so shell
    scripts can consume ``engine-meta.toml`` without their own TOML parser.
    """
    configure_logging()
    arguments = list(sys.argv[1:] if argv is None else argv)
    if arguments[:1] == ["meta"]:
        parser = argparse.ArgumentParser(prog="release_tools.py meta")
        parser.add_argument(
            "--key",
            required=True,
            choices=("abi_version", "supported_macos_range", "min_launcher_version"),
        )
        parser.add_argument("--file", type=Path, help="alternative engine-meta.toml")
        parsed = parser.parse_args(arguments[1:])
        meta = load_engine_meta(parsed.file)
        # An absent optional key prints nothing, so shell callers testing
        # ``-n`` get the same answer as for an empty value.
        value = meta.get(parsed.key)
        print("" if value is None else value)
        return EXIT_OK
    if arguments:
        raise ReleaseError(f"unknown arguments: {' '.join(arguments)}", EXIT_USAGE)
    root = repo_root()
    print("release_tools: shared helpers for the release scripts")
    print(f"repository root: {root}")
    print("channels: " + ", ".join(CHANNELS))
    print("engine prefixes: " + ", ".join(f"{key}->{value}" for key, value in OS_PREFIXES.items()))
    meta = load_engine_meta()
    print(f"abi_version: {meta['abi_version']}")
    print(f"supported_macos_range: {meta['supported_macos_range']}")
    if meta.get("min_launcher_version"):
        print(f"min_launcher_version: {meta['min_launcher_version']}")
    return EXIT_OK


if __name__ == "__main__":
    run(main)
