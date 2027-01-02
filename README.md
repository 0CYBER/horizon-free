> [!WARNING]
> This repository is not in any way affiliated with Horizon original devs or Microsoft/Mojang.
>
> The goal of this fork is to return local account play with **YOUR** minecraft assets without Microsoft profile authentication
>
> You can download its builds in [RELEASES](https://github.com/0CYBER/horizon-free/releases/latest) section
>
> Lower part of the README is fully original

<br><br><br><br>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/media/readme/title-dark.png">
    <img src="docs/media/readme/title-light.png" alt="Horizon" width="320">
  </picture>
</p>

<p align="center">
  <b>Minecraft 26.4.1, rewritten from scratch in Rust.</b><br>
  Play on existing worlds and servers.
</p>

<p align="center">
  <a href="https://playhorizon.dev/download"><img src="docs/media/readme/download-button.png" alt="Download the Horizon launcher for Windows, macOS and Linux" width="400"></a><br>
  <sub>You need your own copy of Minecraft: Java Edition. Download Horizon only from playhorizon.dev or this repository's <a href="https://github.com/horizon-rust/horizon/releases">Releases</a>. Other sources are not Horizon. See <a href="docs/security.md#official-download-sources">official download sources</a>.</sub>
</p>

<p align="center">
  <a href="https://playhorizon.dev/docs/install"><b>Install guide</b></a> ·
  <a href="https://playhorizon.dev/docs/"><b>Docs</b></a> ·
  <a href="https://playhorizon.dev/mods"><b>Mods</b></a> ·
  <a href="docs/design/mod-api/roadmap.md"><b>Modding Roadmap</b></a> ·
  <a href="#official-smp"><b>SMP</b></a> ·
  <a href="https://discord.gg/playhorizon"><b>Discord</b></a>
</p>

<p align="center">
  <img src="docs/media/readme/hero-lookout.webp" alt="A player's view from a wooden lookout over a village: a friend in diamond armour sneaks at the edge while a creeper flashes white behind her, another friend rides a horse between the houses below, and forest, snowy peaks and the sea run to the horizon" width="100%">
</p>

<p align="center">
  <img src="docs/media/readme/signs.webp" alt="Three wooden signs: 3.5x faster start than modded Java, 38 percent more FPS than Java with Sodium, and a mod API to port your mods to Rust" width="100%">
</p>

<p align="center">
  <sub>*<a href="benchmarks/perf/windows-9800x3d-5080-2026-10-29.md">October 2026 benchmark</a> of Horizon v0.2.97 against Java Edition 26.3 with Sodium, Lithium, FerriteCore and ImmediatelyFast on a Ryzen 7 9800X3D with an RTX 5080. More computers on the <a href="https://playhorizon.dev/benchmarks">benchmarks page</a>.</sub>
</p>

<h2 align="center">Official SMP</h2>

<p align="center">
  Our community survival server at <code>play.playhorizon.dev</code> runs on Horizon's own Rust server.<br>
  Everyone is welcome with Horizon or a compatible 26.4.1 client.
</p>

<h2 align="center">What you get</h2>

- **Vanilla Minecraft:** survival, creative and hardcore in every dimension, with vanilla terrain, mobs, villagers and redstone. Your existing worlds open as they are.
- **Multiplayer:** join vanilla and Horizon servers, play over LAN, or share a local world with friends by invite code. You can [host a server](https://playhorizon.dev/docs/hosting) too.
- **Mods & shaders:** Horizon's own mod system (content, native Rust, and sandboxed WebAssembly `.hmod` packages) plus WGSL shader packs. Browse the [catalogue](https://playhorizon.dev/mods), read the [Modding Book](docs/modding/src/introduction.md), or check the [Modding Roadmap](docs/design/mod-api/roadmap.md).
- **Beyond vanilla:** terrain up to 1,024 chunks away, HDR, controller support, graphics presets and dynamic lights.
- **Dedicated server:** Rust server software built for high performance, low memory usage, and near-instant startup. See the [server benchmarks](docs/performance/server-benchmarks.md).

<h2 align="center">What you need</h2>

- **Your own copy of Minecraft: Java Edition.** Horizon ships no Minecraft files. Sign in with a Microsoft account that owns Java Edition. The launcher can reuse a 26.4.1 installation or download the files it needs from Mojang.
- **Windows, macOS or Linux:** Windows on x64 or ARM64, macOS 12 or later, Linux on x86-64.
- **FreeBSD:** FreeBSD 15.1 or later on x86-64; [the client must be built from source](docs/native-client.md#freebsd), and there is no official launcher binary yet.

<h2 align="center">Made by the Horizon Team</h2>

<table align="center">
  <tr>
    <td align="center" width="140"><a href="https://github.com/kacpherek"><img src="https://github.com/kacpherek.png?size=160" width="80" alt="Kacper"><br><b>Kacper</b></a></td>
    <td align="center" width="140"><a href="https://github.com/Online5277"><img src="https://github.com/Online5277.png?size=160" width="80" alt="Cosmic"><br><b>Cosmic</b></a></td>
    <td align="center" width="140"><a href="https://github.com/levzzz5154"><img src="https://github.com/levzzz5154.png?size=160" width="80" alt="levzzz"><br><b>levzzz</b></a></td>
    <td align="center" width="140"><a href="https://github.com/rdbtCVS"><img src="https://github.com/rdbtCVS.png?size=160" width="80" alt="rdbt"><br><b>rdbt</b></a></td>
    <td align="center" width="140"><a href="https://github.com/dezer-x"><img src="https://github.com/dezer-x.png?size=160" width="80" alt="Anthony S"><br><b>Anthony S</b></a></td>
    <td align="center" width="140"><a href="https://github.com/NikitaMGrimm"><img src="https://github.com/NikitaMGrimm.png?size=160" width="80" alt="Nikita"><br><b>Nikita</b></a></td>
    <td align="center" width="140"><a href="https://github.com/ludovic111"><img src="https://github.com/ludovic111.png?size=160" width="80" alt="Ludovic Marie"><br><b>Ludovic Marie</b></a><br><sub>Founder</sub></td>
  </tr>
</table>

<p align="center">
  <sub>and everyone who has contributed</sub><br><br>
  <a href="https://github.com/horizon-rust/horizon/graphs/contributors">Everyone who has contributed to Horizon</a>
</p>

<p align="center">
  <sub>Sponsored by</sub><br><br>
  <a href="https://blacksmith.sh"><img src="docs/media/readme/blacksmith.png" alt="CI powered by Blacksmith" width="280" align="middle"></a>
  &nbsp;&nbsp;&nbsp;&nbsp;
  <a href="https://coderabbit.link/horizon">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/media/readme/coderabbit-dark.png">
      <source media="(prefers-color-scheme: light)" srcset="docs/media/readme/coderabbit-light.png">
      <img src="docs/media/readme/coderabbit-light.png" alt="Code reviews by CodeRabbit" width="260" align="middle">
    </picture>
  </a>
</p>

<p align="center">
  <a href="docs/native-client.md#run-from-a-checkout"><b>Build guide</b></a> ·
  <a href="docs/README.md"><b>Developer docs</b></a> ·
  <a href="CONTRIBUTING.md"><b>Contributing</b></a> ·
  <a href="GOVERNANCE.md"><b>Governance</b></a> ·
  <a href="https://opencollective.com/horizonrust"><b>Sponsor</b></a>
</p>

<sub>Horizon is released under the [GNU LGPL, version 3 or later](LICENSE), for the project's original work. Code merged before the move from MIT stays available under the [MIT licence](LICENSES/MIT.txt). Dependencies keep their own licences, see the [notices](THIRD_PARTY_NOTICES.md). Founded by [Ludovic Marie](https://lu4ovic.com) and built by the Horizon Team and [its contributors](https://github.com/horizon-rust/horizon/graphs/contributors) (GitLab period: [credits](docs/gitlab-period-credits.md)). You can support it on [Open Collective](https://opencollective.com/horizonrust) (fiscally hosted by [Open Source Collective](https://opencollective.com/opensource)), where every income and expense is public.</sub>

<sub>NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT. Minecraft is a trademark of Mojang Synergies AB; its code and assets belong to Mojang and Microsoft under the [Minecraft EULA](https://www.minecraft.net/en-us/eula).</sub>
