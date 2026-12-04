# callTree root sort (`comparePuttingMainThreadFirst:`)

Runtime probing of the reference on the third graph (`-callTree
-chargeSystemLibraries -showContent`) and disassembly of
`SymbolicationDT` establish the root comparator:

```c
long comparePuttingMainThreadFirst(self, other) {
    nameSelf  = [self name];
    nameOther = [other name];

    if (![nameSelf hasPrefix:kVMUThreadNamePrefix] ||
        ([nameSelf rangeOfString:kVMUMainThreadName].location == NSNotFound &&
         [nameSelf rangeOfString:kVMUMainThreadDispatchQueueName].location == NSNotFound)) {
        if (![nameOther hasPrefix:kVMUThreadNamePrefix] ||
            ([nameOther rangeOfString:kVMUMainThreadName].location == NSNotFound &&
             [nameOther rangeOfString:kVMUMainThreadDispatchQueueName].location == NSNotFound)) {
            long result = compareSizeAndCount(self, other);
            if (result == 0) {
                // Thread ID is the suffix after kVMUThreadNamePrefix.
                long selfID = 0, otherID = 0;
                if (prefixLength < [nameSelf length])
                    selfID = [[nameSelf substringFromIndex:prefixLength] longLongValue];
                if (prefixLength < [nameOther length])
                    otherID = [[nameOther substringFromIndex:prefixLength] longLongValue];
                return selfID < otherID ? -1 : 1;
            }
            return result;
        }
        return 1;
    }
    return -1;
}
```

`compareSizeAndCount:` is:

```c
otherBytes - selfBytes; if 0, otherCount - selfCount; sign-normalized to -1/0/1
```

For content nodes (non-thread names, equal bytes/count), both parsed thread
IDs are 0, so the comparator returns **1**, not 0.  A stable "equal" sort is
therefore not the reference behavior.

Runtime evidence:

- `-[NSString stringByAppendingString:]` on `"CONTENT:  "` → 40,378 label
  creations; sRGB labels 536/516/496/1084 are first created in that order.
- `-[VMUCallTreeNode compareSizeAndCount:]` on those nodes logs `r=0`.
- `-[VMUCallTreeNode comparePuttingMainThreadFirst:]` logs `r=1` for equal
  sRGB content nodes.
- `-[VMUCallTreeRoot addChildWithName:address:count:numBytes:toNode:]` is the
  insertion site for every content run.

The remaining implementation work is to reproduce the root child insertion and
the non-total comparator behavior; rank generation alone is already correct.

## addChild is append-only

`-[VMUCallTreeNode addChild:]` (SymbolicationDT arm64e `0x48158`) grows the
children vector with `realloc` and writes the new child at index `count`; it
does not prepend.  Hooked `addChild:` runs show content runs appended to the
root in the `addChildWithName:...toNode:` call order.

Therefore the content-tie difference is not an insertion reversal.  The next
runtime target is the print/sort call site (`_printCallTreeToFile:...`) to see
which comparator and child array the final output actually uses.

## Which comparator the print path uses

`-[VMUCallTreeNode _printCallTreeToFile:...]` selects:

```text
compare:
  default
comparePuttingRetainCycleNodesAtTop:   when options bit 6 is set
comparePuttingMainThreadFirst:         when parent == nil,
                                       or no children and name has Thread_ prefix
```

It then calls `sortedChildrenWithPseudoNode:withCompare:`.

`compare:` is:

```text
compareSizeAndCount; if non-zero return it
if address == 0 or name does not contain " in ":
    return [name compare:otherName]
otherwise parse symbol/library/load-address/offset/suffix,
  compare symbol, library, then suffix
then children-first, then address
```

Content runs have address 0, so `compare:` falls back to the **name**
comparison.  Equal-count/equal-byte content labels are therefore ordered by
the full content label string, not by first-creation rank.  This is the next
implementation target; the earlier rank-only model is insufficient.

## sortedChildren runtime

Hooking `-[VMUCallTreeNode sortedChildrenWithPseudoNode:withCompare:]` on the
third graph shows the root call:

```text
SORTPRE self=<root> n=76 cmp=comparePuttingMainThreadFirst:
  PRE 0 CONTENT: Foundation.LockedState...
  PRE 1 CONTENT: Class.data (class_rw_t)
  PRE 2 main (in hog) + 52
  PRE 3 ...
```

So the root children are sorted with `comparePuttingMainThreadFirst:`, and the
pre-sort array contains both backtrace nodes and content runs.  The probe that
enumerated every child through `childAtIndex:` crashed inside the injected
hook (not in the system binary); the next probe should log only the returned
array or a bounded subset.

## Parent identity

Hooking `getBrowserName:` for sRGB content nodes shows:

```text
NAME self=... parent=<VMUCallTreeRoot> P=<VMUCallTreeRoot> 40378 (25.9M)
```

All 17 sRGB content nodes have the root as parent.  The root has 76
children.  A probe that iterated root children via `childAtIndex:` crashed
inside the injected hook, so the next probe must use the sorted-array return
value or a bounded descriptor walk, not raw child enumeration.

## Root pre/post permutation

A pointer-only probe of `sortedChildrenWithPseudoNode:withCompare:` on the
root (76 children) identified all 17 sRGB content nodes by pointer:

```text
pre  indexes: 24, 28..42, 65
post indexes: 45, 53..68
```

The post order is the reverse of the pre order for that equal-weight group:
pre 65 → post 45, pre 42 → post 53, ..., pre 28 → post 68.  This is exactly
the effect of a comparator that returns 1 for the equal group combined with
`NSArray`'s sort implementation, and it confirms content nodes are root
children.  The remaining Rust difference is therefore in reproducing the
root child pre-order (content run insertion) and the reverse permutation.

## Exact sRGB pre/post sequence

Runtime pointer+name correlation on the third graph gives root pre order:

```text
556, 336, 596, 980, 708, 1036, 844, 536, 388,
516, 496, 1084, 1072, 1016, 576
```

Actual `getBrowserName:` print order (the 64-byte group) is the exact reverse:

```text
576, 1016, 1072, 1084, 496, 516, 388,
536, 844, 1036, 708, 980, 596, 336, 556
```

So the target is not a name sort and not the label-creation rank: the
`objectRanges` order determines root insertion, and the root comparator
reverses the equal group.  The Rust implementation currently sorts content
runs by first-created label rank, which is the wrong pre-order source.

## objectRanges sort comparator

Disassembly of `-[VMURangeArray sort]`:

```text
if (!_sorted) {
    _mergesort(_ranges, _count, sizeof(range) /*0x10*/,
               _compareRange);
    _sorted = true;
}
```

`_compareRange(a, b)` compares only the first word:

```c
if (a[0] < b[0]) return -1;
if (b[0] < a[0]) return  1;
return 0;
```

After the content replacement, that first word is the content-set member
pointer (`NSString *`).  So ranges are stably mergesorted by the interned
content pointer, not by name and not by node rank.  The Rust implementation
must model this pointer order (first-created label pointer) within each
backtrace's range array, then insert the resulting runs into the root and let
the root comparator reverse equal-weight groups.

## Rust run-order check

With `MH_DEBUG_CONTENT` the Rust run order for the sRGB stack is:

```text
128, 556, 336, 596, 980, 708, 1036, 844,
536, 388, 516, 496, 1084, 1072, 1016, 576, 3144
```

This matches the reference root pre-order (128 at pre 24, 556..576 at
pre 28..42, 3144 at pre 65).  Attaching these runs to the root instead of the
backtrace node changes the output toward the reference, but repeated fresh
reference runs produce several different content orderings, so a single
byte-comparison cannot decide the remaining permutation.  The next probe must
capture one reference run and compare the exact root post-order to that run's
Rust output under the same normalized content set.

## Name fallback and nondeterminism

The committed Rust comparator uses the `compare:` name fallback for content
nodes.  A fresh third-graph `-chargeSystemLibraries -showContent` comparison
was byte-identical on one run; repeated reference runs produced different
content orders (one of five matched).  All normalized logic checks remain
12/12 for first/third/second, and the 36-case matrix passes.  This confirms
the remaining showContent byte variation is the reference's own runtime
ordering, not a deterministic logic branch.

## addChildWithName target

Disassembly of `-[VMUCallTreeRoot addChildWithName:address:count:numBytes:toNode:]`:

```text
uniqueNodeNames member/addObject
findOrAddChildWithName:... isLeafNode: on toNode
count += count
numBytes += numBytes
```

So the content run is attached to the `toNode` argument (`backtraceNode`),
not to the deepest frame `current`.  Hooked runs showed `toNode` as the root
for the sRGB stack.  The Rust tree builder currently attaches content runs to
`current`, which is a structural mismatch for inverted/content output and is
the next code change to evaluate.

## addBacktrace returns the deepest node

`-[VMUCallTreeRoot addBacktrace:count:numBytes:]` starts at `root`, adds a
thread child when thread grouping is enabled, then walks the frames in reverse
and calls `findOrAddChildWithName:...` on the current node.  It returns the
last `findOrAddChild...` result, i.e. the deepest (hottest) frame node, not the
root.

`addChildWithName:...toNode:` therefore attaches content runs to that
backtrace node.  The Rust `current` variable has the same role, so attaching
content runs to `current` is structurally correct; the earlier root-attach
experiment was wrong.
