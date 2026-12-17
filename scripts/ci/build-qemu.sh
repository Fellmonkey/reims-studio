#!/usr/bin/env bash
# Builds QEMU and the engine tools for one Linux engine leg.
#
# Env contract:
#   QEMU_TARGETS      comma-separated QEMU target list (x86_64-softmmu)
#   QEMU_BINARIES     space-separated ninja targets (qemu-system-x86_64)
#   RUSTUP_TOOLCHAIN  already set by the caller
#
# Mirrors upstream scripts/install-ctl.sh: rustup proxies first on PATH,
# RUSTUP_TOOLCHAIN pinned to the nightly GNU toolchain via env, and stock
# GNU binutils nm with the LLVM plugin hidden.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
# shellcheck source=scripts/ci/lib.sh
. "$script_dir/lib.sh"

cd "$(repo_root)"

require_env QEMU_TARGETS QEMU_BINARIES RUSTUP_TOOLCHAIN

export PATH="$HOME/.cargo/bin:$PATH"
which cargo nm
nm --version | head -n 1
# EPHEMERAL RUNNER MUTATION (CI-23): GNU nm loads LLVMgold from
# /usr/lib/bfd-plugins and aborts on the bitcode rustc embeds in the
# staticlib. Hide it for this build only; the runner is disposable.
if [ -d /usr/lib/bfd-plugins ]; then
  sudo mv /usr/lib/bfd-plugins /usr/lib/bfd-plugins.disabled
fi
cd upstream/reims-vgpu
# EPHEMERAL CHECKOUT MUTATION (CI-23): xtask calls `nm` by bare name;
# call GNU binutils absolutely instead. Only the throwaway checkout is
# edited, never the upstream repository. Candidate for patches/.
grep -rl 'output("nm"\|run("nm"' xtask/src | while read -r source_file; do
  sed -i 's/output("nm",/output("\/usr\/bin\/nm",/g; s/run("nm",/run("\/usr\/bin\/nm",/g' "$source_file"
done
read -r -a qemu_binaries <<< "$QEMU_BINARIES"
# EPHEMERAL CHECKOUT MUTATION (CI-23): the Makefile asks ninja for
# `qemu-system-x86_64`, but this leg builds another guest target
# (`${qemu_binaries[0]}`). Only the throwaway checkout is edited; the
# upstream repository is untouched and nothing here is committed.
sed -i "s/ qemu-system-x86_64\$/ ${qemu_binaries[0]}/" Makefile
rustc --version
rm -rf build/qemu
make qemu QEMU_CONFIGURE="--target-list=${QEMU_TARGETS} --enable-libusb --disable-docs --disable-debug-info --disable-guest-agent --disable-werror"
# `make qemu` builds only the system emulator; the bundle needs
# qemu-img too, as upstream's install-ctl.sh gets from ninja all.
ninja -C build/qemu qemu-img "${qemu_binaries[@]}" || ninja -C build/qemu
