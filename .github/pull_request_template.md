## What this changes

<!-- One or two sentences. Link the issue if there is one. -->

## How it was tested

<!-- The new tests, and any live run (with made-up data). -->

## Checklist

- [ ] The test came first, and failed before the change
- [ ] `make test` passes
- [ ] `make lint` passes
- [ ] `make deny` passes (no new GPL, LGPL or AGPL dependency)
- [ ] No new macOS permission prompt, or the reason is above
- [ ] Nothing new leaves loopback in local-only mode
- [ ] No focus stealing: no app activation, raised window or cursor move without the user's yes
- [ ] Docs updated where the behavior changed
