## Behavior

Use this recipe in a root layer. Without a snapshot or a custom mirror, stable suites include their updates and security updates.

Set `snapshot` to a timestamp of the [Debian snapshot archive](https://snapshot.debian.org), for example, `20240501T024440Z`. It pins the suite, its updates, and its security updates to their state at that time. The recipe skips the update suites that Debian does not provide, for example, for `sid`. Move the timestamp forward to pick up newer security updates. Debian limits how long the metadata of update suites is valid, so the recipe disables this check for the snapshot. APT still verifies all signatures.

The recipe marks a custom `mirror` as trusted, so APT accepts it without a valid signature. The `components` parameter applies to that custom mirror. The recipe does not add update suites to a custom mirror.

## Example

For example, add the recipe to a root layer (set `root = true` instead of a parent):

```toml title="layers/base.toml"
root = true
recipes = ["core/debian-bootstrap"]

[parameters."core/debian-bootstrap"]
suite = "trixie"
```

## Automatic Snapshots

Set `snapshot = "auto"` and bake with `--lock` to record the current UTC
timestamp in `rugix-bakery.lock`. Each subsequent ordinary bake selects a new
timestamp. Use `--frozen` to reuse the recorded timestamp for the same suite.
The installed system also uses the snapshot. Configure live mirrors in a
later recipe if devices need to fetch newer packages themselves.
