# Contributing to REDA

Thank you for helping. REDA is developed in a private repository, and each version is published here as one commit. Issues and pull requests are welcome here. We carry an accepted change over to the private repository by hand, and may adapt it, so it appears here with the next version instead of being merged.

## Licence of contributions

REDA's public releases are licensed under the GNU General Public License, version 3 or later (see [LICENSE](LICENSE)). **Contributions are dual licensed: you provide your change under both the GPL-3.0-or-later and the MIT License**, so that REDA can most likely move to MIT further down the road.

By opening a pull request, or otherwise submitting a change, to openreda/openreda, you agree that:

1. Your contribution is licensed under both the GNU General Public License, version 3 or later, and the MIT License below (`GPL-3.0-or-later OR MIT`), so anyone may use it under either. You (or your employer, if it owns your work) stay the copyright holder.
2. You have the right to submit it under both licences. It is your own work, or it comes from a source whose licence allows it to be provided under both, and you say which source.
3. The REDA maintainers may include your contribution both in the GPL releases and in a later release of REDA under the MIT License.

We ask for both licences so that we can release all of REDA under MIT later, your change included, without having to ask every contributor again (see [Why GPL now, and MIT later](README.md#why-gpl-now-and-mit-later)). If you cannot agree to this, please open an issue that describes the change instead of sending code.

Do not submit code copied from GPL or LGPL projects (KiCad, LibrePCB, Horizon EDA and others), or from any source that is not permissively licensed. They are fine as references for ideas, but their code cannot be relicensed under MIT.

```
MIT License

Copyright (c) <year> <contributor>

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Sign-off

Confirm the terms above by adding a `Signed-off-by:` line to every commit (`git commit -s`), and by ticking the licence box in the pull request template. A pull request without both cannot be merged.

## Building

See [Building from source](README.md#building-from-source). Run `cargo fmt --all --check` and `cargo clippy --workspace` before opening a pull request. The tests are not in this repository.
