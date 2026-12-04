# High-water mark format (`second.memgraph`)

`-highWaterMark -callTree` on the reference full-stack graph:

```text
High water mark of allocated heap + VM memory:   25 MB  at malloc stack log record index 40,809
     Current total allocated heap + VM memory:   25 MB  at malloc stack log record index 40,809
  Cumulative total allocated heap + VM memory: 26.8 MB
            Total heap + VM memory operations:  40,809  allocations: 40,597  deallocations:    212
```

The high-water index equals the complete record count (40,809), so the
selected object set is the live set at the end of the log.  The tree node
count matches the default callTree (40,378), but the byte total is 25.0M
rather than the default 25.6M; this is a difference in VM-region size
accounting, not object selection.

Current implementation prints the four header lines, injects the high-water
sizes into the tree, and matches `-highWaterMark -callTree` byte-for-byte on
the reference graph.
