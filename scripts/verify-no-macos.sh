#!/bin/bash
# Verify that all offline analysis and symbol tools have zero Apple framework /
# Objective-C / CoreFoundation / CoreSymbolication dependencies.
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT" || exit 2
FAIL=0
TMP=$(mktemp -d "${TMPDIR:-/tmp}/no-macos.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

# 1. No Apple framework / Objective-C / subprocess / dynamic-loader FFI in pure offline crates.
if grep -RInE '#\[link|extern "C"|Command::new\(|dlsym\(|objc_msgSend|objc_retain|target_os *= *"macos"' \
  crates/xsym/src \
  crates/xsymbols/src \
  crates/xmalloc-history/src \
  crates/xheap/src \
  crates/xleaks/src \
  crates/xvmmap/src >"$TMP/no-macos.src" 2>&1; then
  echo "FAIL  source-level Apple API use"
  sed -n '1,8p' "$TMP/no-macos.src" | sed 's/^/       /'
  FAIL=1
else
  echo "PASS  source-level Apple API use"
fi

# 2. No build.rs in offline analysis or symbol crates.
HAS_BUILD_RS=0
for c in xsym xsymbols xmalloc-history xheap xleaks xvmmap xfootprint; do
  if [ -f "crates/$c/build.rs" ]; then
    echo "FAIL  crates/$c/build.rs exists"
    HAS_BUILD_RS=1
    FAIL=1
  fi
done
[ "$HAS_BUILD_RS" -eq 0 ] && echo "PASS  no build.rs in offline crates"

# 3. No Apple / -sys crates in offline crate dependency trees.
if cargo tree --prefix none -p xsym -p xsymbols -p xmalloc-history -p xheap -p xleaks -p xvmmap -p xfootprint 2>/dev/null \
  | grep -Ei '(^| )(objc|core-foundation|cocoa|security-framework|-[a-z0-9]+-sys) ' >"$TMP/no-macos.crates"; then
  echo "FAIL  platform-specific crate dependency"
  sed -n '1,8p' "$TMP/no-macos.crates" | sed 's/^/       /'
  FAIL=1
else
  echo "PASS  dependency tree has no Apple/-sys crates"
fi

# 4. Mach-O linkage audit (macOS host only) across all 6 offline binaries.
if command -v otool >/dev/null 2>&1 && [ -f "target/release/xmalloc_history" ]; then
  for bin_name in xmalloc_history xheap xleaks xvmmap xfootprint xsymbols; do
    bin_path="target/release/$bin_name"
    [ -f "$bin_path" ] || continue
    otool -L "$bin_path" >"$TMP/no-macos.otool" 2>/dev/null
    if grep -Ei 'Foundation|AppKit|CoreFoundation|CoreGraphics|Symbolication|objc' "$TMP/no-macos.otool" >/dev/null; then
      echo "FAIL  $bin_name Mach-O links an Apple framework"
      grep -Ei 'Foundation|AppKit|CoreFoundation|CoreGraphics|Symbolication|objc' "$TMP/no-macos.otool" | sed 's/^/       /'
      FAIL=1
    else
      echo "PASS  $bin_name Mach-O links only non-Apple-runtime libraries"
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
