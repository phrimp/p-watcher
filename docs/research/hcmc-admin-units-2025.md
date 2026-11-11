# HCMC administrative units after the 2025 reorganisation: old ↔ new mapping sources

Researched 2026-11-11. Read-only: no third-party code was installed or run. Data files were
downloaded to a scratch directory outside the repo (`/tmp`) and parsed with a stdlib-only script
to count rows; nothing was added to the repo. Repo facts come from the GitHub API
(`api.github.com/repos/<owner>/<repo>`, `/git/trees`, `/issues`) and raw files on that date.
"Unverified" marks anything we could not confirm against a primary source.

Goal: for the **new** Thành phố Hồ Chí Minh, every new ward / commune / special zone (name, type)
and, for each, the **old** wards / communes / townships (name, type, old district-level unit, old
province) it was formed from, in a machine-readable form traceable to the legal text.

## 1. The legal texts

### 1.1 Province level: Nghị quyết 202/2025/QH15

- Number and date: **Nghị quyết số 202/2025/QH15** of the Quốc hội "về việc sắp xếp đơn vị hành
  chính cấp tỉnh", passed **12 June 2025** at the 9th session of the XV National Assembly, signed by
  Chủ tịch Quốc hội Trần Thanh Mẫn ([pbgdpl.cantho.gov.vn](https://pbgdpl.cantho.gov.vn/nghi-quyet-so-2022025qh15-cua-quoc-hoi-ve-viec-sap-xep-don-vi-hanh-chinh-cap-tinh);
  full text reprinted by [daibieunhandan.vn](https://daibieunhandan.vn/print/10375832.html)).
- HCMC clause, Điều 1 khoản 16: "Sắp xếp toàn bộ diện tích tự nhiên, quy mô dân số của Thành phố Hồ
  Chí Minh, tỉnh Bà Rịa - Vũng Tàu và tỉnh Bình Dương thành thành phố mới có tên gọi là Thành phố Hồ
  Chí Minh. Sau khi sắp xếp, Thành phố Hồ Chí Minh có diện tích tự nhiên là 6.772,59km2, quy mô dân
  số là 14.002.598 người." ([daibieunhandan.vn reprint](https://daibieunhandan.vn/print/10375832.html)).
  The clause number comes from the newspaper reprint; the vbpl.vn and thuvienphapluat.vn copies
  returned HTTP 403 to us, so it is **not checked against an official portal copy**.
- Effect: in force from the date passed; local government of the new provinces starts operating on
  **1 July 2025**; old local governments keep working until then
  ([pbgdpl.cantho.gov.vn](https://pbgdpl.cantho.gov.vn/nghi-quyet-so-2022025qh15-cua-quoc-hoi-ve-viec-sap-xep-don-vi-hanh-chinh-cap-tinh)).
- Country-wide result: 34 provincial units (28 provinces, 6 cities)
  ([same page](https://pbgdpl.cantho.gov.vn/nghi-quyet-so-2022025qh15-cua-quoc-hoi-ve-viec-sap-xep-don-vi-hanh-chinh-cap-tinh)).

### 1.2 Commune level: Nghị quyết 1685/NQ-UBTVQH15

- Number and date: **Nghị quyết số 1685/NQ-UBTVQH15** of the Ủy ban Thường vụ Quốc hội "về việc sắp
  xếp các đơn vị hành chính cấp xã của Thành phố Hồ Chí Minh năm 2025", dated **16 June 2025**,
  signed by Trần Thanh Mẫn ([thuviennhadat.vn metadata](https://thuviennhadat.vn/van-ban-phap-luat-viet-nam/nghi-quyet-1685-nq-ubtvqh15-2025-sap-xe%CC%81p-cac-don-vi-hanh-chinh-cap-xa-ho-chi-minh-661124.html);
  [LuatVietnam English translation](https://english.luatvietnam.vn/co-cau-to-chuc/resolution-1685-nq-ubtvqh15-2025-reorganization-of-commune-level-administrative-divisions-of-ho-chi-minh-in-2025-403012-d1.html)).
  In force from the date passed; the new commune-level governments operate from 1 July 2025
  ([thuvienphapluat.vn article quoting Điều 2](https://thuvienphapluat.vn/phap-luat/phuong-15-quan-tan-binh-doi-thanh-phuong-gi-phuong-15-tan-binh-sau-sap-nhap-thanh-may-phuong-854128-224295.html)).
- Structure: Điều 1 has **164 numbered clauses**: clauses 1–163 each create one new unit, clause 163
  is Côn Đảo, and clause 164 states the totals
  ([LuatVietnam English](https://english.luatvietnam.vn/co-cau-to-chuc/resolution-1685-nq-ubtvqh15-2025-reorganization-of-commune-level-administrative-divisions-of-ho-chi-minh-in-2025-403012-d1.html)).
- **Count (clause 164):** after the arrangement HCMC has **168** commune-level units: **113 phường,
  54 xã, 1 đặc khu**. Of these, 112 phường + 50 xã + 1 đặc khu (= 163) are formed by the arrangement
  and **5 are not arranged**: phường Thới Hòa and xã Long Sơn, Hòa Hiệp, Bình Châu, Thạnh An
  ([LuatVietnam English](https://english.luatvietnam.vn/co-cau-to-chuc/resolution-1685-nq-ubtvqh15-2025-reorganization-of-commune-level-administrative-divisions-of-ho-chi-minh-in-2025-403012-d1.html);
  [baodauthau.vn](https://baodauthau.vn/tphcm-co-113-phuong-54-xa-va-1-dac-khu-sau-sap-xep-post180312.html)).
  So "163" (luatvietnam's list title) and "168" are both right: 163 newly formed + 5 unchanged.
- **Format: no annex, no table.** The mapping is prose, one clause per new unit, e.g. clause 1:
  "Sắp xếp toàn bộ diện tích tự nhiên, quy mô dân số của phường Bến Nghé, một phần … phường Đa Kao
  và … phường Nguyễn Thái Bình (Quận 1) thành phường mới có tên gọi là phường Sài Gòn"; clause 2
  puts Tân Định with "the remaining part" of Đa Kao into phường Tân Định; clause 3 makes phường Bến
  Thành from Bến Thành, Phạm Ngũ Lão, part of Cầu Ông Lãnh and the rest of Nguyễn Thái Bình
  ([LuatVietnam English](https://english.luatvietnam.vn/co-cau-to-chuc/resolution-1685-nq-ubtvqh15-2025-reorganization-of-commune-level-administrative-divisions-of-ho-chi-minh-in-2025-403012-d1.html)).
  Clause 61 creates phường Tân Sơn from "phần còn lại của Phường 15 (quận Tân Bình) sau khi sắp xếp
  theo quy định tại khoản 60" ([thuvienphapluat.vn](https://thuvienphapluat.vn/phap-luat/phuong-15-quan-tan-binh-doi-thanh-phuong-gi-phuong-15-tan-binh-sau-sap-nhap-thanh-may-phuong-854128-224295.html)).
  Clauses cross-reference each other ("phần còn lại … sau khi sắp xếp theo khoản N"), and partial
  units carry area/population figures, not boundaries. Parsing it is possible but brittle; the
  official table in §2.1 already encodes it.
- **Access caveat (unverified against the official portal):** we could not fetch the Vietnamese
  full text from an official site. The MOJ copy (`moj.gov.vn/…/5096/TP HCM.docx`), vbpl.vn,
  thuvienphapluat.vn and hoatieu.vn all returned HTTP 403 to us, and a site-restricted search found
  no copy on vanban.chinhphu.vn, quochoi.vn, congbao.chinhphu.vn or hochiminhcity.gov.vn. Clause
  content above comes from LuatVietnam's English translation and thuvienphapluat.vn articles quoting
  the text.

### 1.3 Unit codes: Quyết định 19/2025/QĐ-TTg

The Prime Minister's decision on the code list of administrative units (Phụ lục 1 provinces,
Phụ lục 2 communes), posted by the National Statistics Office (NSO, formerly GSO / Tổng cục Thống kê)
on 30 June 2025 ([nso.gov.vn](https://www.nso.gov.vn/default/2025/07/quyet-dinh-ban-hanh-bang-danh-muc-va-ma-so-cac-don-vi-hanh-chinh-viet-nam/)).
The number 19/2025/QĐ-TTg comes from the attachment's file name and from
[thanglequoc's README](https://github.com/thanglequoc/vietnamese-provinces-database/blob/master/README.md);
the page body does not state it. The 5-digit new codes (e.g. Phường Sài Gòn = 26740, Phường Thủ Dầu
Một = 25747, Đặc khu Côn Đảo = 26732, per the NSO table in §2.1) are the join key used by every dataset below.

## 2. Machine-readable sources

### 2.1 NSO "Bảng chuyển đổi ĐVHC mới – cũ" (official) — recommended

- Where: [danhmuchanhchinh.nso.gov.vn](https://danhmuchanhchinh.nso.gov.vn/), menu "Chuyển đổi ĐVHC
  mới-cũ", file `https://danhmuchanhchinh.nso.gov.vn/TAPTIN/BangChuyendoiĐVHCmoi_cu_final.xlsx`.
  On 2026-11-11 the server returned HTTP 200, `Last-Modified: Thu, 23 Oct 2025 01:28:19 GMT`,
  1,146,952 bytes, SHA-256 `213966723785859dedd7c88965d6f12f8c3c508c91796e003804cf60a1054fc2`
  (our download). The same site also has an old/new lookup page (Doi_Chieu_Moi.aspx) and history
  page (Lich_Su_Moi.aspx).
- Publisher: NSO, the body that issues the official unit codes. The portal's decree column cites
  202/2025/QH15 for HCMC ([danhmuchanhchinh.nso.gov.vn](https://danhmuchanhchinh.nso.gov.vn/)). The
  file itself does **not** cite 1685/NQ-UBTVQH15 per row; traceability to the resolution is by
  content (spot checks below).
- Licence: none stated on the portal (unverified; it is a government publication, no explicit
  open-data licence found).
- Format: xlsx with two sheets, `Tổng hợp_có merge` (merged cells) and `Tổng hợp_không merge ` (flat,
  one row per old→new pair; use this one). Columns: `Tỉnh, thành phố` | `Tên Xã mới` | `Mã Xã mới` |
  `Tên Xã cũ` | `Mã Xã cũ` | `Ghi chú` | `Quận/huyện` (old, with code) | `Tỉnh cũ` (with code). Type
  is the name prefix (Phường / Xã / Thị trấn / Đặc khu). The `Ghi chú` column says whether an old
  unit went in whole or in part.
- HCMC coverage (our count of the flat sheet, rows where `Tỉnh, thành phố` starts with
  "Thành phố Hồ Chí Minh"; values trimmed of whitespace):

  | Measure | Count |
  |---|---|
  | Rows (old→new pairs) | **493** |
  | Distinct new units | **168** = 113 Phường + 54 Xã + 1 Đặc khu (matches clause 164) |
  | Distinct old commune-level units | **441** = 273 old HCMC + 91 Bình Dương + 77 Bà Rịa–Vũng Tàu |
  | Old types | 287 Phường, 137 Xã, 17 Thị trấn |
  | Plus | 1 row for Huyện Côn Đảo (district with no communes), empty old-commune name and code |
  | Old district-level units | 37 |
  | Old units split across >1 new unit | 47 (at most 3 pieces each) |
  | Max old units in one new unit | 7 |
  | `Ghi chú` values | Nhập toàn bộ 389; Nhập một phần 93; Giữ nguyên 5; Nhập một phần diện tích 2; Nhập một phần diện tích, toàn bộ dân số 1; Đổi tên từ một phần Phường 15 1; Đổi tên, đổi loại hình từ một phần thị trấn Lai Uyên 1; Sắp xếp toàn bộ huyện Côn Đảo thành đặc khu Côn Đảo 1 |

  The 441 old-unit total matches the press figure "168, giảm 61,9% so với 441 đơn vị"
  ([tuoitre.vn](https://tuoitre.vn/tp-hcm-du-kien-co-168-phuong-xa-sau-sap-nhap-voi-binh-duong-ba-ria-vung-tau-20250417161149142.htm),
  via search summary), and 273 matches the HCMC proposal's "273 đơn vị (210 phường, 58 xã, 5 thị
  trấn)" ([vnexpress.net](https://vnexpress.net/tp-hcm-giam-hon-60-phuong-xa-4874480.html), via search summary).
  The 5 `Giữ nguyên` rows are exactly the 5 units clause 164 lists as not arranged.
- Spot checks against the resolution text (all match): Sài Gòn = Bến Nghé (whole) + Đa Kao (part) +
  Nguyễn Thái Bình (part); Tân Định = Tân Định (whole) + Đa Kao (part); Bến Thành = Bến Thành, Phạm
  Ngũ Lão (whole) + Cầu Ông Lãnh, Nguyễn Thái Bình (part); Tân Bình = Phường 13, 14 + part of 15
  (Q. Tân Bình), Tân Sơn = rest of Phường 15; Côn Đảo = whole Huyện Côn Đảo.
- Known quirks found while parsing: some new-name cells carry a trailing newline (e.g.
  `"Phường Thủ Dầu Một\n"`), and code 25837 appears both as `"Phường Chánh Phú Hòa"` and
  `"Phường Chánh Phú Hòa\n"`; untrimmed, a naive count gives 169 new units and 114 phường. Trim every
  cell. The province header rows (`THÀNH PHỐ HÀ NỘI  ` etc.) must be skipped. Codes are text with
  leading zeros.
- No GitHub issues tracker; no published errata found (unverified).

### 2.2 tranngocminhhieu/vietnamadminunits (MIT) — good cross-check

- [GitHub](https://github.com/tranngocminhhieu/vietnamadminunits), MIT licence, last push
  2025-10-08, 47 stars, 1 open issue (GitHub API). PyPI `vietnamadminunits` 1.0.4, uploaded
  2025-10-08 ([pypi.org](https://pypi.org/project/vietnamadminunits/)).
- Sources: danhmuchanhchinh.gso.gov.vn, sapnhap.bando.com.vn and Google geocoding (README); raw
  snapshots `data/raw/danhmuchanhchinh.gso.gov.vn_ward_2025-07-18.csv`,
  `data/raw/sapnhap.bando.com.vn_ward_2025-07-17.csv`. Does not cite 1685 or 202 by number.
- Mapping file: `data/processed/convert_legacy_2025_with_location_and_default_ward.csv` (10,602
  rows, nationwide). Columns include old `province/district/ward` + codes, `isMergedWard`,
  `isDividedWard`, `newWard`, `newWardCode`, centroids/bounds, and `isDefaultNewWard` (the author's
  pick of one target for a split ward; heuristic, not legal). New-unit list:
  `data/processed/2025_34-province-3221-ward_with_location.csv` (file name says 3221, it has 3,321
  rows; HCMC = 168).
- HCMC: 493 old→new pairs, 442 old keys (441 + Côn Đảo), 168 new. **Our comparison: the set of
  (old code, new code) pairs for HCMC is identical to the NSO table** (0 differences either way).
- Issues: #1 province codes changed after 1 July not matching other sources (closed); #5 asks
  whether the library will follow 2026 changes (open)
  ([issues](https://github.com/tranngocminhhieu/vietnamadminunits/issues)). No reported HCMC errors.

### 2.3 sunshine-tech/VietnamProvinces (GPL-3.0-or-later)

- [GitHub](https://github.com/sunshine-tech/VietnamProvinces); PyPI `vietnam-provinces` 2026.9.0,
  2026-09-20, licence GPL-3.0-or-later (`pyproject.toml`, PyPI). Data source: NSO
  (README "Data source"); issue #14 "Use official data from danhmuchanhchinh.nso.gov.vn" (closed
  2025-12-21).
- It vendors the NSO file as `dev/seed-data/2025-07/BangChuyendoiĐVHCmoi_cu_khong_merge.csv`.
  For HCMC this CSV is **row-for-row identical** to the NSO flat sheet we downloaded (493 rows, 0
  differences, our comparison), including the whitespace quirks. Useful as a versioned mirror; the
  GPL licence matters only if we ship their code, not if we derive our own table from the NSO file.

### 2.4 thanglequoc/vietnamese-provinces-database (MIT) — current units only

- [GitHub](https://github.com/thanglequoc/vietnamese-provinces-database), MIT, ~1.9k stars, last
  push 2026-10-14. Built from the NSO API (`danhmuchanhchinh.nso.gov.vn/DMDVHC.asmx`) plus GIS from
  sapnhap.bando.com.vn (README). Tracks decrees up to 388/NQ-UBTVQH16 (v5.2.0, effective
  2026-09-20).
- We found **no old→new mapping table** in the repo tree; it publishes the current units (SQL, JSON,
  GeoJSON, etc.). Useful for boundaries, not for the mapping.

### 2.5 Not usable as the source

- thuvienphapluat.vn / luatvietnam.vn / thuviennhadat.vn per-ward articles and lists: human-readable,
  paywalled or partial, not a dataset.
- Press lists titled "102 xã, phường" refer to the April 2025 HCMC-only proposal, superseded
  ([hethongphapluat.com](https://hethongphapluat.com/phap-luat/chinh-sach-phap-luat/tphcm-thay-ao-moi-danh-sach-102-xa-phuong-sau-khi-sap-xep-lai.html)).

## 3. Has HCMC changed since 1 July 2025?

thanglequoc's decree table lists 2026 changes only for Đồng Nai (30/2026/QH16, 237/NQ-UBTVQH16),
Quảng Ninh (36/2026/QH16) and Bắc Ninh (39/2026/QH16, 388/NQ-UBTVQH16)
([README](https://github.com/thanglequoc/vietnamese-provinces-database/blob/master/README.md)); the NSO
portal's decree column shows the same three ([danhmuchanhchinh.nso.gov.vn](https://danhmuchanhchinh.nso.gov.vn/)).
A search summary reports that on 11 Sep 2026 the HCMC Party standing committee decided to keep the
168 units for now (source not opened; **unverified**). Treat 168 as current, but re-check the NSO
decree page (`NghiDinh.aspx`) before each data refresh.

## 4. Recommendation

**Use the NSO conversion table (§2.1, flat sheet) as the single source, cross-checked by
vietnamadminunits (§2.2), with Nghị quyết 1685/NQ-UBTVQH15 + 202/2025/QH15 as the cited legal basis.**

Reasons: it is published by the agency that issues the unit codes; it is already one row per
old→new pair with codes, old district and old province; it marks whole vs partial transfers; its
counts match clause 164 exactly; two independent community datasets agree with it pair-for-pair for
HCMC. The resolution has no table, so parsing it would only reproduce this file less reliably.

Load checks for the HCMC slice (after trimming whitespace and dropping header rows):

- new units = **168** (113 Phường, 54 Xã, 1 Đặc khu); 163 formed + 5 `Giữ nguyên`;
- old commune-level units = **441** (273 HCMC + 91 Bình Dương + 77 Bà Rịa–Vũng Tàu), plus one
  district-only row for Huyện Côn Đảo;
- pair rows = **493**; old units appearing under more than one new unit = **47**;
- every new code appears with exactly one name.

Store the downloaded file's SHA-256 and `Last-Modified` with the derived table so a changed upstream
file is noticed.

## 5. Caveats for the normalizer

1. **Splits are one-to-many.** 47 old units feed 2–3 new units (e.g. Phường Hiệp Thành, Thủ Dầu Một →
   Thủ Dầu Một and Phú Lợi; Phường Tân Thành, Q. Tân Phú → Tân Sơn Nhì, Phú Thọ Hòa, Tân Phú). An old
   name alone cannot pick the new unit; the table has no street-level split. Return all candidates
   or use a deliberate default (vietnamadminunits' `isDefaultNewWard` is a heuristic, not law).
2. **Old names collide.** 27 old names are shared by 145 old units: numbered wards (131 "Phường N"
   in Quận 3, 4, 5, 6, 8, 10, 11, Bình Thạnh, Gò Vấp, Phú Nhuận, Tân Bình and TP Vũng Tàu) and real names, e.g.
   Phường Tân Định (Quận 1 vs Bến Cát), Phường Phú Mỹ ×3 (Quận 7, Thủ Dầu Một, Phú Mỹ), Phường An
   Phú, Phường Tân Phú, Phường Hiệp Thành, Xã Tân Hưng, Xã Long Hòa, Xã Tân Hiệp, Xã Bình Mỹ, Xã Long
   Tân. Key old units by (name, old district) or by old code, never by name.
3. **New names reuse old names with a different meaning.** 83 new names equal some old name. In 5
   cases the new unit does not even contain the same-named old unit: new Phường Tân Bình (from Q. Tân
   Bình wards 13–15) vs old Phường Tân Bình (Dĩ An → Tân Đông Hiệp); new Phường Phú Thọ (Quận 11) vs old
   Phường Phú Thọ (Thủ Dầu Một); new Phường Tân Thành (Phú Mỹ) vs old Phường Tân Thành (Q. Tân Phú);
   new Phường Tân Hòa (Q. Tân Bình) vs old Phường Tân Hòa (Phú Mỹ); new Phường Tân Phú (Q. Tân Phú) vs
   old Phường Tân Phú (Thủ Đức and Quận 7). Also new Phường Tân Định = old Tân Định (Q1), while old
   Tân Định (Bến Cát) went to Hòa Lợi. A bare "phường Tân Định" in a post is ambiguous between old and
   new meaning; use the article date and other context.
4. **Numbered wards are gone.** No new unit has a number; any "Phường 15" in text is an old name and
   needs the old district to resolve.
5. **Partial transfers by area only.** Four rows move part of an area but all or none of the
   population (`Nhập một phần diện tích`…), and two new units come from a part of a single old unit
   (Tân Sơn from Phường 15, Q. Tân Bình; Xã Bàu Bàng from part of Thị trấn Lai Uyên, with a type
   change). Do not assume the old unit "disappears into" one place.
6. **Type is part of the name.** "Phường X" and "Xã X" can both exist; old Thị trấn units became
   Xã or Phường. Keep the type prefix in the key.
7. **Côn Đảo** maps from a district (Huyện Côn Đảo), not a commune; the row has empty old-commune
   name and code.
8. **Data hygiene:** trailing newlines in name cells, province header rows, leading-zero codes.
9. **Old baseline is 1 Jan 2025**, after the 2024–2025 ward mergers (e.g. HCMC 273 units). Names of
   units abolished by the earlier 2023–2025 mergers (which may still appear in older news) are
   **not** in this table; the NSO legacy list or vietnam-provinces' `legacy` data would be needed
   (not researched here).
10. **Legal text not read from an official portal** (§1.2); clause content relies on LuatVietnam's
    translation and thuvienphapluat.vn quotations. Confirm against the Công báo copy if a dispute
    arises.
