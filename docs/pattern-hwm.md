# Pattern and high-water-mark notes

## `-callTree <classes-pattern>`

`VMUClassPatternMatcher` filters **records before they enter the live map**:

- type 1 (malloc): match the record's `VMUClassInfo` (or the synthetic
  `malloc` class when no class info is attached);
- VM regions: match the `"VM: <type>"` description;
- optional `[size]` / `[lo-hi]` compares the record's allocation size
  (`typeAndSize & 0x0fffffffffffffff`), not its content length;
- the tree then uses the filtered live map, so totals/counts are only the
  matching objects.

A naive class-name filter over decoded nodes is not equivalent: it ignores
the synthetic malloc class, the content-level object description, and the
no-stack filtering.  It was removed rather than kept as an approximation.

## `-highWaterMark`

On the full-stack second graph:

```text
oracle: 2639 lines
port:   2639 lines
diff:   1354 lines
```

The counts match but the selected allocations differ.  High-water mark needs
the per-record timestamp/peak gating from the full MSL record stream; the
archived live node table alone is not enough.  This is the same data boundary
as the missing historical FREE/DEALLOC records.

## Status

- address mode: exact and in the 36-case matrix;
- pattern mode: not implemented;
- high-water mark: not implemented (requires full record timestamps).
