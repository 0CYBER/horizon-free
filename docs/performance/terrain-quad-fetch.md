# Terrain records as instance attributes

For [#29396](https://github.com/horizon-rust/horizon/issues/29396), the question is whether
giving the vertex fetcher one record per quad saves more than drawing a six-index instance
for each one costs.

## A repeatable draw test

```sh
cargo run --release -p horizon-client-render --example quad_layout_bench -- --fetch
```

Run on an idle GPU. The adapter must support indirect first instance and timestamps inside
command encoders. The example prints the adapter, API, quad and draw counts and the median of
31 GPU samples per path after six warmups. It alternates which path draws first. Add
`--small` for a quick check with eight sections.

Both paths use the existing seeded hills. They draw the same faces in the same order into a
1024 × 1024 target. The example rejects an empty image or a difference in any RGBA8 byte.
It runs once with every eligible face and once with every fourth candidate to vary density.
This thinning is synthetic. It does not estimate how many quads the visibility pass will reject.

* The storage path uses the section's narrow or wide layout, the game's decoder and a list
  of retained indices. The section origin is an instance attribute.
* The attribute path receives two `Uint32x3` attributes per instance. The
  [draw command](../../crates/horizon-client-render/examples/quad_layout_bench/fetch.rs)
  uses the first instance to select the first retained quad and sets the base vertex to
  four times the section index. The [vertex shader](../../crates/horizon-client-render/examples/quad_layout_bench/fetch.wgsl)
  reads the section origin from storage at `origins[v >> 2u]`, where `v` is the vertex
  index. The timings include this extra lookup at each vertex.
* Both use one indexed indirect command per nonempty group of up to 256 candidates.
  The benchmark gives attributes an advantage by expanding and gathering all records before
  timing starts and omitting faces that would still need a second fetch. The fragment shader
  just returns the interpolated test colour.

With 256 sections on an RTX 3090 using Vulkan, the storage draw was faster at both
densities.

| Candidate step | Quads | Draws | Storage (ms) | 24 B instance (ms) |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 192,557 | 1,077 | 0.10035 | 0.18227 |
| 4 | 48,258 | 1,072 | 0.04403 | 0.06758 |

## Draws after quad culling

A separate local Vulkan experiment on an RTX 3090 used 6,109 captured solid sections.
A fixed camera and a second view with a stepped depth pyramid gave the following draw
lists. The visibility pass selected the quads. Its time is excluded from this first table.
Each cell is a median in milliseconds for 21 draws of the list after four warmups at
1920 × 1080. The output was identical for all four variants in each view.

| Candidates | Retained | Commands | Storage | Instance ID | 16 B instance | 24 B instance |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 394,123 | 120,177 | 1,901 | 0.07680 | 0.12800 | 0.12800 | 0.12902 |
| 514,594 | 39,680 | 2,310 | 0.04096 | 0.05632 | 0.05632 | 0.05632 |

The ID still fetches the record from storage. The 16-byte version carries the narrow record
and its address. The 24-byte version carries both halves of an expanded record. All keep a
storage fallback for corners they cannot represent directly.

Including the second culling pass and its writes to the draw list made the gap
larger. Each cell below is the median of 27 GPU samples in milliseconds after
four warmups. The same inputs produced the same RGBA8 bytes for each path.

| Retained | Storage | Instance ID | 16 B instance | 24 B instance |
| ---: | ---: | ---: | ---: | ---: |
| 120,177 | 0.13210 | 0.18330 | 0.18534 | 0.19046 |
| 39,680 | 0.12493 | 0.13926 | 0.14029 | 0.14131 |

Changing the six-index draw to a four-vertex strip gave draw-only medians of
0.12595 and 0.05530 ms. In these two views every tested attribute variant was
slower than the storage path on this adapter.

The seeded example does not include the capture, shaders or harness from this
second experiment. Use the seeded test above for comparisons on another adapter.
These timings cover geometry submission and vertex work with a simple colour pass.
They do not predict the change in whole-frame time.
