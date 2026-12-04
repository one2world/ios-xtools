#!/bin/bash
# Assert that the Rust implementation has no Apple-runtime/API dependency.
# Data strings in the demangler compatibility tables are intentionally not
# treated as dependencies; only code-level API/ABI use is rejected.
set -u
ROOT=$(cd "$(dirname "$0")" && pwd)
cd "$ROOT"
FAIL=0
TMP=$(mktemp -d "${TMPDIR:-/tmp}/no-macos.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

check() {
  local desc="$1"; shift
  if "$@" >"$TMP/no-macos.out" 2>&1; then
    echo "PASS  $desc"
  else
    echo "FAIL  $desc"
    sed -n '1,8p' "$TMP/no-macos.out" | sed 's/^/       /'
    FAIL=1
  fi
}

# 1. No Apple framework / Objective-C / dynamic-loader code in xmalloc-history, xsym, or xsymbols.
if grep -RInE '#\[link|extern "C"|Command::new\(|dlsym\(|objc_msgSend|objc_retain|target_os *= *"macos"' src ../xsym/src ../xsymbols/src >"$TMP/no-macos.src" 2>&1; then
  echo "FAIL  source-level Apple API use"
  sed -n '1,8p' "$TMP/no-macos.src" | sed 's/^/       /'
  FAIL=1
else
  echo "PASS  source-level Apple API use"
fi

# 2. No platform-specific crates/build script.
if [ -f build.rs ] || [ -f ../xsym/build.rs ] || [ -f ../xsymbols/build.rs ]; then
  echo "FAIL  build.rs exists"; FAIL=1
else
  echo "PASS  no build.rs"
fi
if cargo tree --prefix none 2>/dev/null | grep -Ei '(^| )(objc|core-foundation|cocoa|security-framework|-[a-z0-9]+-sys) ' >"$TMP/no-macos.crates"; then
  echo "FAIL  platform-specific crate dependency"
  sed -n '1,8p' "$TMP/no-macos.crates" | sed 's/^/       /'
  FAIL=1
else
  echo "PASS  dependency tree has no Apple/-sys crates"
fi

# 3. Mach-O linkage (macOS host only) across all offline analysis binaries.
if command -v otool >/dev/null 2>&1 && [ -f ../../target/release/xmalloc_history ]; then
  for bin_name in xmalloc_history xheap xleaks xvmmap xfootprint xsymbols; do
    bin_path="../../target/release/$bin_name"
    [ -f "$bin_path" ] || continue
    otool -L "$bin_path" >"$TMP/no-macos.otool" 2>/dev/null
    if grep -Ei 'Foundation|AppKit|CoreFoundation|CoreGraphics|Symbolication|objc' "$TMP/no-macos.otool" >/dev/null; then
      echo "FAIL  $bin_name Mach-O links an Apple framework"
      grep -Ei 'Foundation|AppKit|CoreFoundation|CoreGraphics|Symbolication|objc' "$TMP/no-macos.otool" | sed 's/^/       /'
      FAIL=1
    else
      echo "PASS  $bin_name Mach-O links only non-Apple-runtime libraries"
      sed -n '2,5p' "$TMP/no-macos.otool" | sed 's/^/       /'
    fi
    if nm -u "$bin_path" 2>/dev/null | grep -E 'objc_|_NS[A-Z]|CF[A-Z]' | grep -vE '__NSGetArg[vc]|__Unwind_' >"$TMP/no-macos.nm"; then
      echo "FAIL  $bin_name undefined Apple runtime symbols"
      sed -n '1,8p' "$TMP/no-macos.nm" | sed 's/^/       /'
      FAIL=1
    else
      echo "PASS  $bin_name no undefined Apple runtime symbols"
    fi
  done
fi

[ "$FAIL" -eq 0 ] && echo "RESULT: NO APPLE RUNTIME DEPENDENCY" || echo "RESULT: FAILED"
exit "$FAIL"
