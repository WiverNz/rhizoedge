# Licences of pictures, icons, fonts and documents

Rhizo Edge is not open source and may be sold one day. So every graphic asset needs a
right of use that somebody checked at the source. This is a technical record, not legal advice.

- [assets.json](assets.json) is the only registry. The interface shows the credits from it.
- [evidence/](evidence/) keeps what the source said on the day of the check, with permanent
  links and checksums, in case the page changes.
- [THIRD_PARTY_ASSETS.md](../../THIRD_PARTY_ASSETS.md) is made from the registry.

## What may be used

| Terms | Rule |
| --- | --- |
| Own work, CC0, public domain by the author, CC BY, free font licences | Allowed when confirmed |
| CC BY-SA, CERN-OHL-S and other share-alike terms | Not in the product without a decision of the owner. A changed picture must be passed on under the same licence |
| NonCommercial, NoDerivatives, unknown | Never |
| Pictures of shops, makers and image searches | Never without written permission |

## How to check a photo

1. Open the page of the photographer, not a copy. A file on Wikimedia Commons counts when the
   photographer uploaded it, or when a review compared it with the source.
2. Doubt it when the author is "assumed", when author and uploader differ, when camera data is
   missing in an account with few uploads, or when the account has copyright warnings.
3. Register it with an evidence file, run `scripts/ui/assets.py --write` and look at the credit in
   the interface.

A Creative Commons licence covers the copyright only. Trademarks, people and artworks in the
picture are a separate question.

## Fields of an asset

| Field | Meaning |
| --- | --- |
| `id`, `path`, `sha256` | What it is. Drawings that a running Bench Wiring delivers have `bench_types` instead of a path |
| `origin` | `own`, `generated` or `third_party` |
| `distribution` | `product` is delivered with the interface or firmware, `runtime` comes from Bench Wiring, `repository` is documentation |
| `source_url`, `author`, `license`, `attribution`, `retrieved`, `modifications`, `evidence` | Required for work of others |
| `verification` | `verified`, `owner_to_confirm` or `unconfirmed`, with the reason. Only `verified` enters the product |

## What is enforced

- `scripts/ui/assets.py` runs in CI and before a release: every graphic file is registered and
  unchanged, the licence is on the list, the evidence names the same source and licence.
- `ui/rhizo-ui/build.rs` stops the build of the interface at a picture that is not registered
  as usable. This also covers the Docker image and the desktop program.
- `scripts/ui/assets.py --dist ui/rhizo-ui/dist` checks a finished build.

No tool can tell whether a licence is valid or whether the uploader really was the author.

## Audit of 2026-12-22

- **Plant photos:** 10 of 22 rested on doubtful statements: fiddle-leaf fig, rubber plant,
  rosemary, peace lily, spider plant, dragon tree, pepper, lavender, ZZ plant and aloe. They were
  replaced, and so was the golden pothos, whose camera data was cut out. The monstera photo is
  the same picture, now taken from the photographers' own account. The old files were in commit
  `b3418bf` for some hours. They are still in the Git history. No release contained them.
- **Hardware drawings:** own work of Bench Wiring. The Perma-Proto boards follow Adafruit's
  board files including copper and print, so these drawings stay under CC BY-SA 3.0. Six more
  parts take only positions from open board files and name them.
- **Logo:** made with an image generator and signed as such. The terms give the output to the
  user, but promise no uniqueness. Do a trademark search before selling anything under it.
- **PicoScope guide:** may be passed on unchanged, only in this repository.
- **Bench photo:** the owner confirmed on 2026-12-22 that `docs/assets/prototype/bench.jpg` is their own.

## Pictures the owner uploads

Photos uploaded on a Hub (PRD 132) belong to whoever uploaded them. They stay in that Hub's
database, are never shipped with Rhizo Edge and never enter `assets.json`. In the owner's own
prototype, plant photos are copied to the owner's own Cloud without asking; before any public
release they may leave a Hub only with consent (M14-017). They must not be copied into the
repository unless their author says so and they are registered like any other picture.
