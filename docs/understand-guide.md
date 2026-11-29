# The understand answer: what each field means

One set of definitions for everyone who answers the `understand` task: the person
labelling or checking the golden set (`corpus/golden/`), a reviewer answering the review
queue, the hand-written rules, and the LLM's prompt (`config/prompts/understand/`). When
a definition changes here, the prompt gets a new version and the golden set is checked
against it.

Status: **proposed 2026-11-11** from the first golden-set comparison
(`docs/evals/2026-11-11-baseline.md`), where most disagreements were boundary cases the
old definitions left open. To be confirmed during the golden set's human check. Groups,
the new categories, `proposed_category` and `people` added 2026-11-28 with prompt
`understand/5` (docs/specs/categories.md, slice K.3); the one-line definitions the prompt
shows live in `config/categories.yaml` and must say the same as the tables below.

## group

The kind of item, which decides what happens to it (docs/specs/categories.md):

| Group | What it covers | Not this |
|---|---|---|
| news | something that happens or happened: an event, a change, an announcement, a report about local life | |
| whats_on | something a resident can still go to, with a time and a place: an exhibition, a concert, a fair, a meetup, a festival day, a free health check | a report about a ceremony or festival already held, or local life (news/community) |
| classified | a listing: a room or flat for rent, a job, something for sale, a service offered | an official notice about a service (news/notice) |
| flagged | never shown: a scam, spam, adult content | |

The boundary that matters most: **something to go to, with a time and a place, is
`whats_on`; a report about local life, or a ceremony already held, is `news/community`.**
A listing's ad signals ("ad signals: price, phone" in the LLM's item block, the gate's
names) are a hint, never proof: a news article quoting a price is still news.

## category

An id of `config/categories.yaml`, `group/name`, in the answer's group. The prompt
(`understand/5`) lists them with the one-line `definition` that file gives each.

### news: pick the first that fits, in this order

| Category | What it covers | Not this |
|---|---|---|
| news/traffic | anything happening on a road: crashes, a vehicle on fire, congestion, closed or changed roads, traffic rules and their enforcement at a place | a road being built (infrastructure) |
| news/weather | rain, floods, tides, storms, heat, landslides, and warnings about them | |
| news/utilities | power, water and telecom: cuts, works, prices and tariffs | a power plant being built (infrastructure) |
| news/incident | a physical event at a place off the road: fire, collapse, drowning, explosion, someone hurt, a theft, robbery or assault at a place, and the police follow-up of such an event | fraud, online scams, drug rings, corruption, trials of old cases (other) |
| news/notice | an announcement telling people something concrete they must do or will face, with a when or where: a closure, a schedule, a deadline, a rule taking effect, a warning, an official denial of false news | leaders' directions, plans, targets, speeches, meetings, budgets, statistics (other) |
| news/infrastructure | building, upgrading or planning public works: roads, bridges, metro, canals, parks, public buildings; their site clearance and compensation | |
| news/community | local life reported: ceremonies and festivals already held, awards, charity, health campaigns for residents, stories of people | something residents can still go to (whats_on) |
| news/other | everything else: national and city politics and policy, the economy, crime cases without a place event, opinion, entertainment, news from abroad | |

### whats_on

| Category | What it covers |
|---|---|
| whats_on/event | an event a resident can go to, with a time and a place: an exhibition, a concert, a fair, a festival day, a meetup, a workshop, a sports game open to join, a free health check |
| whats_on/other | something else to go to or join at a time and place: a class starting, a group outing, a volunteer call |

### classified

| Category | What it covers | Not this |
|---|---|---|
| classified/rental | a room, flat, house, shop or office offered or wanted for rent; a room-mate wanted | |
| classified/job | a job offered or wanted, with no fee or deposit asked first | a job that asks for money first (flagged/scam) |
| classified/for_sale | things or property offered or wanted for sale: goods, vehicles, land, a flat, a business to take over | |
| classified/service | a service offered by a person or business: repairs, moving, cleaning, tutoring and courses, food delivery, beauty, pet care | |
| classified/other | any other listing or advertisement: lost and found, giveaways between residents, an ad for a shop or brand | |

### flagged

| Category | What it covers |
|---|---|
| flagged/scam | **a job, loan or deal that asks for a deposit or a fee first, or promises easy money** (high pay for light work, online tasks, investment returns); fake prizes and impersonation |
| flagged/spam | bulk promotion with nothing local in it: click bait, links to follow, follow-for-follow, gambling and betting |
| flagged/adult | sexual content or sexual services offered |
| flagged/other | anything else that must never be shown: hate, threats, private data of others |

Items a spam pattern of the quality gate matches are flagged by the gate and never reach
this answer.

## proposed_category

`null`, unless no category of the group fits: then the category is the group's
`…/other` and `proposed_category` names the category to add, `{slug, label_vi,
label_en}`, with a slug in lower-case English joined by `_` (`pet_care`). An operator
reviews the proposals that recur (`pipeline categories proposals`, slice K.6).

## summary

One sentence in Vietnamese. For news: what happened, where, and when if given. For a
listing or something to go to: what is offered or on, where, when, and at what price if
given ("Phòng trọ có máy lạnh cho thuê ở phường Bình Thạnh, giá 4 triệu đồng/tháng").

It is published on the map, so:
- it never names a private person (a victim, a driver, a suspect, a resident, a
  commenter, a seller): say who they are instead ("một tài xế", "nam thanh niên 25
  tuổi", "người dân", "chủ nhà"). Public officials in their role, organizations,
  companies and places may be named (prompt `understand/3`);
- it never gives a phone number, a contact token, a handle, an email or a link, nor
  "liên hệ", "inbox" or other contact wording: readers reach the post through its link
  (prompt `understand/5`).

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

## people

For `whats_on`, `classified` and `flagged` items: the people the item names as offering,
organising or asking, each with:

- `name`: as the item writes it ("chị Lan", "Công ty ABC"), or "" when no name is given;
- `role`: seller, landlord, employer, recruiter, organizer, service_provider,
  scammer_suspect (for flagged scams), other;
- `contacts`: each `{kind, value}`, kind one of phone, zalo, facebook, telegram, email,
  url. Phones and emails are given by their token exactly as shown (`[số điện thoại 1]`,
  `[email 1]`): a reviewer sees the masked text, like the LLM. A Zalo number is the phone's
  token with kind zalo. Handles and links aren't masked: as written.

Every contact the item gives goes somewhere: contacts with no clear owner go in a person
with name "" and role other. Never a token the item doesn't have (the answer is then
invalid and goes to review), never an invented contact. People the item only reports
about (a victim, a customer) are not listed. An empty list when the item names nobody and
gives no contact. For news, always empty: victims, drivers and suspects are never
recorded.

The people are kept only in the `private` schema, with the real values put back for the
tokens; nothing about them is ever published.
