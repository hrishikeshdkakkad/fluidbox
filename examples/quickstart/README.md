# quickstart sample

The repository `./fluidbox quickstart` hands to an agent. It is deliberately
small and deliberately broken: `cartTotal` in `src/cart.js` ignores each item's
quantity, so one of the three tests in `test/cart.test.js` fails.

```bash
npm test        # 2 pass, 1 fail — until an agent (or you) fixes src/cart.js
```

The quickstart never edits this directory. It copies it to
`.fluidbox/quickstart/repo`, and fluidbox then gives the agent a copy of *that*
inside a sandbox — so the sample stays broken and the quickstart stays
repeatable. The fix comes back to you as a diff.

Nothing here is specific to fluidbox: no config file, no annotations, no agent
instructions. It is an ordinary repository with a failing test, which is the
point — your own repository needs nothing added either.
