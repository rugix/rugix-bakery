## Behavior

Use this recipe in a root layer. Without a snapshot or a custom mirror, stable suites include their updates and security updates.

A snapshot pins the suite, its updates, and its security updates to one timestamp. It disables the validity-date check for these sources only. The recipe skips the update suites that Debian does not provide, for example, for `sid`. Move the timestamp forward to pick up newer security updates.

A custom mirror is passed to mmdebstrap as a trusted source. The components parameter applies to that custom mirror. The recipe does not add update suites to a custom mirror.

## Example

For example, add the recipe to a root layer (set `root = true` instead of a parent):

```toml title="layers/base.toml"
root = true
recipes = ["core/debian-bootstrap"]

[parameters."core/debian-bootstrap"]
suite = "trixie"
```
