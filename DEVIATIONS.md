# Departures from the code rules (section 9 of DESIGN.md)

| Subject of the rule | Where | Why |
|---|---|---|
| No global mutable state | `rrc-tools/src/frontend.rs`, `RECEIVED` | libretro callbacks carry no user data, so a frontend can only receive through a global |
