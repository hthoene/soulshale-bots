# soulshale-bots

Test bots for Minecraft: Java Edition servers, written in Rust. A bot joins your server like a real player. It walks,
mines, crafts, fights and works towards a goal, for example *get an iron ingot*.

Use them to

- **fill a server** with players that behave like players,
- **compare two servers:** the same bot does the same on both, and you see the first moment where they differ,
- **let an AI assistant play:** it can start bots, give them goals and see through their eyes.

The bots speak the protocol of **Minecraft 26.4.1**.

## Start a bot

You need [Rust](https://rustup.rs) and a **test server** with `online-mode=false`, because bots have no Minecraft
accounts. Turn the whitelist off (`white-list=false`) or add the names of the bots. Do not open such a server to the
internet: anyone can join it under any name.

```sh
git clone https://github.com/hthoene/soulshale-bots
cd soulshale-bots
cargo build --release
target/release/soulbot run --server localhost:25565 --name Steve --goal obtain:iron_ingot:1 --exit-when-done
```

**It works when** Steve joins the server and walks off to find wood. The bot stops by itself when it has the iron ingot.

The first build downloads the Vanilla server once and reads recipes and blocks from it. If you have no JDK 25, it
downloads one too. Set `SOULBOT_SERVER_JAR` to use a server jar you already have. This repository holds no data of Mojang.

## What next?

| You want to | Command |
|---|---|
| Start 50 bots that explore | `soulbot run --server localhost:25565 --name Bot --count 50 --goal explore` |
| Compare two servers | `soulbot compare --a host:25565 --b host:25566 --goal obtain:iron_ingot:1 --ticks 2400` |
| Control bots from a program | `soulbot serve --server localhost:25565 --http 127.0.0.1:7071` |
| Connect an AI assistant (MCP) | `soulbot mcp --server localhost:25565` |
| See all goals | `soulbot goals` |

The same seed gives the same decisions: add `--seed 7`.

Bots accept a server's resource packs without downloading them, so they also join servers that require one. Add
`--decline-resource-packs` to test what your server does when a player refuses.

## Documentation

- [Reference](docs/reference.md): [goals](docs/reference.md#goals), [command line](docs/reference.md#command-line),
  [API and MCP](docs/reference.md#control-api-and-mcp), [comparing servers](docs/reference.md#determinism-and-compare-mode),
  [combat](docs/reference.md#combat), [memory](docs/reference.md#memory)
- [Design](docs/design.md): how the parts fit together, and how to add skills and goals

## Building and checking

```sh
cargo build --release
scripts/check.sh   # file lengths, format, clippy (warnings are errors), tests
```

Clean code is enforced by the workspace lints (`Cargo.toml`, `clippy.toml`): clippy pedantic,
no `unwrap`/`expect`/`panic` outside tests, functions of at most 150 lines, and every
`#[allow]` names its `reason`. `scripts/file-lengths.sh` keeps every Rust file at most 1500 lines.

## Licence

Apache License 2.0, see [LICENSE](LICENSE). The protocol codecs and generated Vanilla tables come
from the Soulshale server project (Apache 2.0). Minecraft is a trademark of Mojang AB; this
project is not affiliated with Mojang or Microsoft.
