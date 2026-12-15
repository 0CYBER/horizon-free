# Third-party rendering references and historical clean-room record

> **Historical record:** [shader-packs-spec.md](shader-packs-spec.md) and
> [provenance-log.md](provenance-log.md) are preserved as the historical record of the October 2026
> clean-room shader rewrite (#6739, #1555). The two-team clean-room ban on reading third-party
> renderers no longer applies.

Going forward, Horizon follows standard open-source licence compliance as set out in
[CONTRIBUTING.md#licence](../../CONTRIBUTING.md#licence):

- **Allowed:** Code and technical references under LGPL-3.0-compatible licences (MIT, BSD, ISC,
  zlib, Apache-2.0, MPL-2.0, LGPL-2.1-or-later, LGPL-3.0). Any adapted code must keep its upstream
  copyright line and licence notice and add an entry (project, version or commit, licence, affected
  files) to [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md), noting `LGPL-3.0-only` where
  derived from `LGPL-3.0-only` code. Public specifications and documentation (Khronos
  GLSL/OpenGL/Vulkan/WebGPU, shader-pack format docs, papers) are always allowed.
- **Not allowed:** Mojang/Minecraft proprietary code or assets (never committed; checked by
  `tools/check_public_tree.py`), GPL (any version) or AGPL code (incompatible with LGPL-3.0), and
  proprietary, All-Rights-Reserved, or non-LGPL-compatible projects (such as OptiFine or
  PolyForm-Shield Sodium 0.6+).

## Shader-pack macros (OQ-2)

- **Capability macros (`IRIS_FEATURE_<name>`):** Horizon may define `IRIS_FEATURE_<name>` macros
  for features Horizon genuinely implements, so shader packs can use standard feature detection.
- **Loader-identity macros (`IS_IRIS`, `IRIS_VERSION`):** Kept undefined. Horizon is not Iris, and
  packs use identity macros for loader-specific workarounds.
- **Format macros:** Standard `MC_*` macros documented by the shader-pack format are defined.

## Historical files

| File | Purpose |
| --- | --- |
| [shader-packs-spec.md](shader-packs-spec.md) | Revision 1 (2026-10-24) shader-pack format specification written from public docs for the original `crates/horizon-shaders` rewrite. |
| [provenance-log.md](provenance-log.md) | Source revisions and hashes recorded for Revision 1 of the spec. |
