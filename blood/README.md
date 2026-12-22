# Cowork in Blood

This folder is the [Blood](https://github.com/anomalyco/blood) port of Cowork. It sits next to the Rust code in `crates/`, and Rust is still what we ship. The order of work is in [docs/blood-port.md](../docs/blood-port.md).

This is a rewrite, not a line-by-line copy. If you find a better way to do something while porting it, do it here and say so in the pull request. Rust never calls this code.

## Set up

You need Blood 0.0.19 and Clang 16 or newer. Blood is pre-alpha and any release can break us, so everyone uses the same version. The [Blood README](https://github.com/anomalyco/blood#readme) has the install steps.

On Linux, `clang` and `lld` must be the same major version. Clang 20 with lld 18 fails at link time with `Invalid attribute group entry`.

## Check and test

Run these from `blood/`:

```sh
blood check --all-errors
blood lint
blood test
```

`.blood/` is the compiler's local store. Git ignores it.

## Packages

| Folder | Package | Ported from | State |
| --- | --- | --- | --- |
| `protocol/` | `cowork.protocol` | `crates/cowork-protocol` | Error codes only |

To add one, create a folder with a `package.blood`, list it in `workspace.blood`, and add a row here. Set `caps` to the least the package needs. Pure code gets `caps: []`, which stops it from touching files, the network or the clock.
