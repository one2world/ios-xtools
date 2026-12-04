# Image owner-name metadata

The Binary Images footer carries a `name` column and an executable path.  For
almost every image the original `malloc_history` uses the `name` column for
`-allEvents` and the executable basename for `-callTree`.

Seven images in `first.memgraph` do not follow that rule:

| Binary Images name | path basename | original allEvents label |
|---|---|---|
| `com.unity3d.framework` | `UnityFramework` | `UnityFramework` |
| `com.apple.UIKitCore` | `UIKitCore` | `UIKitCore` |
| `com.apple.AGXMetalA11` | `AGXMetalA11` | `AGXMetalA11` |
| `com.apple.HangTracer` | `HangTracer` | `HangTracer` |
| `com.apple.BacklightServices` | `BacklightServices` | `BacklightServices` |
| `com.apple.CoreUI` | `CoreUI` | `com.apple.coreui` |
| `com.apple.Security` | `Security` | `com.apple.security` |

The graph does not contain the bundle identifier or CFBundle name that
decides these cases.  Disabling the table changes ~229k lines of first-graph
`allEvents`, while third-graph output is unchanged (none of these images are
used there).

Therefore the seven entries are treated as **embedded image metadata**, not
as a derivation rule.  A graph containing another image whose owner name
differs from both the `name` column and the basename cannot be resolved from
the graph alone; this is an explicit information boundary.

The table is keyed by `(name, basename)`, not by address, so it is stable
across ASLR and graph rebuilds.
