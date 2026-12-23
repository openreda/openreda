# REDA

> [!WARNING]
> ## Developer preview: expect things to break
>
> REDA is in early development. **Some things don't work yet, and others will break.** Files saved with one version may not open in the next. Don't rely on it for real work, keep backups of anything you care about, and check every fab file in another viewer before you order a board.

REDA is a free and open-source electronic design automation (EDA) tool written in Rust. In one window you capture a circuit on Schematic Sheets, lay out the PCB that realises it, and produce the files a fab needs to make and assemble the board. The same Commands drive the GUI, the `reda` command-line tool and MCP, so AI agents can work on a design too.

**Licence:** REDA is GPL for now (GNU General Public License, version 3 or later), and we will most likely move it to the MIT License further down the road. See [why](#why-gpl-now-and-mit-later).

Website: **<https://openreda.github.io/openreda/>**

## Screenshots

More, in the light theme too, are on the [website](https://openreda.github.io/openreda/).

![A 555 LED blinker on a Schematic Sheet](site/screenshots/schematic-dark.png)

![The 555 blinker's 2-layer board, with its ground Zone filled](site/screenshots/pcb-dark.png)

![An Output Job that wrote Gerber, drill, BOM and CPL files](site/screenshots/output-job-dark.png)

## Building from source

There are no ready-made downloads yet. Install Rust with [rustup](https://rustup.rs); `rust-toolchain.toml` pins the toolchain. Then:

```sh
cargo run --release -p reda-app              # the app
cargo run --release -p reda-cli -- commands  # the command-line tool: list every Command
cargo run --release -p reda-cli -- mcp       # serve REDA to MCP clients
```

REDA makes no network calls on its own: there is no telemetry and no automatic update check.

## Licence and repositories

**Public releases are GPL.** The source code published at [openreda/openreda](https://github.com/openreda/openreda), and every release built from it, is licensed under the GNU General Public License, version 3 or (at your option) any later version (`GPL-3.0-or-later`). The full text is in [LICENSE](LICENSE). The Starter Library in [`library/`](library/), the symbols, footprints, parts and board templates that ship with REDA, stays under the MIT License (see [library/LICENSE](library/LICENSE)), so you can use and adapt its parts without the GPL applying. The GPL covers REDA itself, not your work: schematics, boards and fab outputs you make with REDA are yours, under whatever terms you choose.

**This repository holds one commit per version.** Development happens in a private repository. Each version is published here as a single commit that replaces all the files, so this repository is always behind. It holds only the source needed to build REDA, not the tests or design documents.

**Contributions are dual licensed, GPL and MIT.** Pull requests to openreda/openreda are welcome, but by opening one you agree to provide your change under [both the GPL-3.0-or-later and the MIT License](CONTRIBUTING.md#licence-of-contributions). That lets us release all of REDA under MIT later, your change included. See [CONTRIBUTING.md](CONTRIBUTING.md) for the full terms.

### Why GPL now, and MIT later

Our goal is for REDA to be MIT licensed. We are not there yet because of when REDA is being built. With AI tools, a fork of an open project can be taken, extended and sold as a paid product very quickly. During early, active development, before REDA has established itself, an MIT release would let anyone do that with the work done so far. The GPL is our protection in the meantime: anyone may use, study, change and share REDA, but anyone who distributes a version of it must publish their source under the same terms.

Third-party code, fonts and data that ship with REDA keep their own licences; they are listed in [`packaging/notices/vendored.txt`](packaging/notices/vendored.txt) and in the app's About box.
