# The understand answer: what each field means

One set of definitions for everyone who answers the `understand` task: the person
labelling or checking the golden set (`corpus/golden/`), a reviewer answering the review
queue, the hand-written rules, and the LLM's prompt (`config/prompts/understand/`). When
a definition changes here, the prompt gets a new version and the golden set is checked
against it.

Status: **proposed 2026-11-11** from the first golden-set comparison
(`docs/evals/2026-11-11-baseline.md`), where most disagreements were boundary cases the
old definitions left open. To be confirmed during the golden set's human check.

## category

Pick the first that fits, in this order:

| Category | What it covers | Not this |
|---|---|---|
| traffic | anything happening on a road: crashes, a vehicle on fire, congestion, closed or changed roads, traffic rules and their enforcement at a place | a road being built (infrastructure) |
| weather | rain, floods, tides, storms, heat, landslides, and warnings about them | |
| utilities | power, water and telecom: cuts, works, prices and tariffs | a power plant being built (infrastructure) |
| incident | a physical event at a place off the road: fire, collapse, drowning, explosion, someone hurt, a theft, robbery or assault at a place, and the police follow-up of such an event | fraud, online scams, drug rings, corruption, trials of old cases (other) |
| notice | an announcement telling people something concrete they must do or will face, with a when or where: a closure, a schedule, a deadline, a rule taking effect, a warning, an official denial of false news | leaders' directions, plans, targets, speeches, meetings, budgets, statistics (other) |
| infrastructure | building, upgrading or planning public works: roads, bridges, metro, canals, parks, public buildings; their site clearance and compensation | |
| community | local life: ceremonies, awards, festivals, charity, health campaigns for residents, stories of people | |
| other | everything else: national and city politics and policy, the economy, crime cases without a place event, opinion, entertainment, news from abroad | |

## summary

One sentence in Vietnamese: what happened, where, and when if given. It is published on the
map, so it never names a private person (a victim, a driver, a suspect, a resident, a
commenter): say who they are instead ("một tài xế", "nam thanh niên 25 tuổi", "người dân").
Public officials in their role, organizations, companies and places may be named
(prompt `understand/3`).

## mentions

The places where the reported thing happens, most precise first, as the item writes them.

- Leave out the country (`Việt Nam`, `cả nước`), the whole city (`TP.HCM`, `Thành phố Hồ
  Chí Minh`), and a province or city when the item names a more precise place in it.
- `role`: site (a point: a building, a crossing, an address), area (a ward, commune,
  district or region), segment_start / segment_end (the two ends of a road stretch),
  reference (named to locate something else: "near X").
- `district`: the ward, commune or district the item gives with the place, else "".
- Places outside the city are listed like any other: the place resolver decides "not in
  the city"; the understand answer only reads the item.

## status

info (news with no state), planned (announced for later), ongoing (happening now),
resolved (over).

## needs_location

True when the item reports something happening at a place in the city but names no
place precise enough to put on a map.
