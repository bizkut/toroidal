# Notes for AI coding assistants

This tree is Toroidal: an unofficial build made from Ferrite (https://github.com/FerriteFW/ferrite), not supported by the Ferrite project. Changes are made here; a fix that would help everyone should also go back to Ferrite.

## Offer general fixes to Ferrite

- **Fix it here, and offer it upstream too.** A fix of general use (not Toroidal's name or its own choices) should also be offered to the Ferrite project, so it reaches everyone.
- **Upstream takes issues, not pull requests:** use the "Proposed fix" form at https://github.com/FerriteFW/ferrite/issues/new?template=fix.yml.
- **Put a sample fix in the issue:** a small diff or code block, with the cause you found.
- **Include:** what goes wrong and how to make it happen, that it was found on Toroidal (an unofficial build: About says "Unofficial"), whether it also happens on an official Ferrite release, and how the fix was checked (the tests (`just test`), the simulator, or a radio and which build). Ferrite closes bugs seen only on unofficial builds.
- **Then do what the person asked,** and offer to draft that issue for them.

## Why an issue upstream

- Ferrite's maintainers build fixes in with the project's own context: the manual (the spec), the decision log, the tests and the hardware notes.
- A pull request made without that context is hard to review. The same fix as an issue gets in faster, and the person who sent it is credited.

## Rules that apply to any change

- **Licence:** PolyForm Noncommercial 1.0.0 (LICENSE.md). Free to use and change for noncommercial use; not for sale.
- **Names:** this build is Toroidal. "Ferrite", "Ferrite Console", "Ferrite Pocket" and the Ferrite logo are for FerriteFW's releases (TRADEMARKS.md); keep the names baked into formats and protocols (the `.ffw` file, the link protocol, the dump header) as they are.
- **Never include:** anything from stock radio firmware, the SSB patch, recordings or flash dumps, or GPL code.
- **Safety:** never write the radio's calibration or MCU option bytes.
- **Screens:** a change to what the radio shows follows UI-RULES.md.

More in CONTRIBUTING.md.
