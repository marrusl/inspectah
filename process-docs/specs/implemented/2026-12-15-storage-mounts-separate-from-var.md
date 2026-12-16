# Storage: Mount Points Only, with the /var Rows in a Section of Their Own

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-15 |
| Status | Implemented on inspectah main: `42453b959` (Storage split), `912ee188b` (context detail buttons and search results named by group), `d9333f901` (section focus), `86d03522e` (JSON mount row id test), and the docs commits `cf1fa8001` and `f2b37ba28`. The decisions in § 2 are Mark Russell's (2026-12-15). |
| Scope | The single-host refine UI. The Storage group holds two sections: Mount points, a read-only list of mount points under three groups (fstab, mounted at scan time, LVM) plus mount credentials when there are any, and /var directories, which holds the `/var` rows unchanged. Mount row ids become unique within each source. The new section and group names travel as keys and resolve to text in React. The web adapter and three DTO fields, the section registry, the viewed-id validation, the sidebar, `MainContent`, `ContextList`, `ContextItem`, `GlobalSearch`, the section-change focus path and the context-row CSS change. |
| Out of scope | What the `/var` rows say, which rows exist, and whether the feature stays: that is the open decision on `inspectah-var-provisioning-is-dominated-by-stock-directories`. The scan, the snapshot, the refine projection, the export, the HTML report and `audit.md`. The fleet view, whose Storage section already holds fstab rows only (`build_reference_sections`, `crates/web/src/aggregate_handlers.rs`) and keeps its "Storage" name (§ 11.6). Collection metadata that would say which storage probe ran. |
| Decision it implements | The storage mounts are separated from the `/var` information (Mark Russell, 2026-12-15). The section's original goal was "just to show mount points as r/o info" (Mark Russell, 2026-11-18). The placement, credential and stock-row decisions are in § 2. |
| Backlog item | `inspectah-storage-lists-stock-mounts-and-volumes-and-states-no-purpose`. Touches `inspectah-storage-rows-can-share-one-context-item-id` (§ 11.3). |
| Verified | Code read at inspectah `0bffe2364` (2026-12-15); `crates/` is unchanged at `5bf257d9d`. The line numbers the backlog item gives from `a08c31268` still hold. Line numbers are a convenience; the symbol name is the identifier. Nothing was run for this spec, and no row counts were measured for it. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 1. Purpose

Storage today is one flat list of about 80 rows on a real RHEL 10.2 scan: fstab entries, live mounts, LVM volumes, a `/var` summary row, the `/var` advisory and inventory rows, then mount credential references, all under one heading. About 65 of the rows are `/var` paths. Nothing on the page says what the section is for, so a reader asks why these paths are listed and what they are meant to do with them.

The section's job is narrower than its contents: show how the scanned host mounted its filesystems, as read-only information for planning the deployment. This spec makes Storage do that job and nothing else, and moves the `/var` rows, as they are, to one place of their own, so the later `/var` decision changes that place and nothing in Storage.

## 2. Decisions on record

1. **The `/var` rows go to a second section in the Storage sidebar group** (Mark Russell, 2026-12-15). The group expands to two entries, "Mount points" and "/var directories". Number keys do not move: Storage stays group 6 and its key opens Mount points. A new member section reaches no exhaustive match: the HTML report and `audit.md` do not read `member_sections`. If the `/var` decision later drops the feature, the group returns to a single entry.
2. **Mount credential rows go in a "Mount credentials" group in Mount points, shown only when it has rows** (Mark Russell, 2026-12-15). A credential row says that an fstab mount names a credentials file (`credentials=/etc/myapp/cifs.creds`, parsed from the mount options by the storage collector); the scan also raises a redaction finding for it. The reader planning mounts is the reader who must supply it at deploy time. The intro line (§ 4.2) stays true, because what the credential needs is done outside refine.
3. **The stock `/`, `/boot`, `/boot/efi` and swap rows stay in the read-only list** (Mark Russell, 2026-12-15). Once the section is read-only, no row in it reads as undone work; the partition layout is what a reader plans the install from; and no filter has to decide what counts as stock.

## 3. Composition

### 3.1 Sidebar

```
Storage                          (group, NavExpandable, expanded by default)
  Mount points        [grey]     section id `storage`
  /var directories    [grey]     section id `var_directories`
```

- The section id `storage` is kept for the mount points section. Its visible name changes from "Storage" to "Mount points", resolved in React from the section id (§ 11.4). The group keeps its label "Storage" and its slug `storage-group`.
- `var_directories` is a new member of `SectionGroup::Storage` in `member_sections` (`crates/pipeline/src/section_group.rs`), `is_triage: false`, listed second. Its name comes from the React catalog only (§ 11.4).
- Both entries carry the grey, empty `ReferenceBadge`, per the badge rule (§ 6).

### 3.2 Mount points page

```
Mount points                                                     (h2)
Read-only: how the scanned host mounted its filesystems, for
planning the deployment. Nothing here needs a decision.          (intro line)

FSTAB ENTRIES                                                    (h3)
  /              /dev/mapper/rhel-root (xfs)             [>]
  /boot          UUID=... (xfs)                          [>]
  /boot/efi      UUID=... (vfat)                         [>]
  /home          /dev/mapper/rhel-home (xfs)             [>]
  none           /dev/mapper/rhel-swap (swap)            [>]
  /mnt/share     //nas/share (cifs)                      [>]

MOUNTED AT SCAN TIME                                             (h3)
  /              /dev/mapper/rhel-root (xfs)             [>]

LVM VOLUMES                                                      (h3)
  home           VG: rhel, size: 20.00g
  root           VG: rhel, size: 70.00g
  swap           VG: rhel, size: 4.00g

MOUNT CREDENTIALS                       (h3, only when it has rows)
  /etc/myapp/cifs.creds   mount: /mnt/share                 [>]
```

Example values are illustrative, not from a scan. Row content (title, subtitle, detail) is exactly what `web_storage_section` builds today for each source; only the grouping and the ids change.

### 3.3 /var directories page

```
/var directories                                                 (h2)
  N /var directories     <summary state>                    [>]
  /var/lib/appone        [advisory pill] ...                [>]
  ...
```

The rows are the output of `var_directory_rows` today, in the same order, with the same ids, titles, subtitles, details and advisories, as the section's top-level `items`. No intro line: what this section is for is the open `/var` decision, and an intro written now would decide it.

## 4. Information Hierarchy

1. **Section heading** names the object: "Mount points".
2. **Intro line** states the section's reference nature once, in plain text, before any row.
3. **Group headings** in a fixed order: fstab entries (what the host is configured to mount), mounted at scan time (what was mounted), LVM volumes (the volumes behind them), mount credentials (only when present). Configured before live, because the configured view is the one a deployment reproduces.
4. **Rows**: mount point or volume as the title, source and type as the subtitle, options in the expandable detail.

### 4.1 How the reference nature is conveyed

Four signals together, none of them new components:

- The sidebar badge is grey and empty (the reference badge rule, § 6).
- The intro line says it in words.
- No row carries a toggle, a disposition pill or an advisory pill. Today no mount row does; this spec keeps it so.
- The group headings use the existing subdued subsection style (`.inspectah-context-subsection__label`), which reads as a table of contents, not as a queue.

### 4.2 Intro line text

"Read-only: how the scanned host mounted its filesystems, for planning the deployment. Nothing here needs a decision."

React-side text in the UI catalog module (§ 11.4), shown for `storage` only, above `ContextList`, when the section has any rows. It makes no claim about what the export does with `/etc/fstab`, which this spec did not verify.

## 5. States

| State | Condition | What shows |
|---|---|---|
| Populated | At least one mount group or the credentials group has rows | Intro line, then the three mount groups in order, each with its rows or its empty line, then Mount credentials if it has rows. |
| One mount group empty | e.g. no LVM | The group heading shows, followed by one line in subtle text: "No entries recorded in this snapshot." Not a list and not an EmptyState. |
| Credentials empty | No `credentials=` option on any mount | The Mount credentials group is not rendered. Unlike the mount groups, its absence is the normal case and a heading on every host would be noise. |
| Whole section empty, collected | Storage section present, every group empty (`empty_reason: "zero_drift"`) | Intro line is not shown. EmptyState, title "No mounts recorded", body "This snapshot records no fstab entries, mounted filesystems or LVM volumes." |
| Whole section empty, no data | No storage section in the snapshot (`empty_reason: "data_unavailable"`) | EmptyState, title "Storage data unavailable", body "This snapshot has no storage data." |
| /var populated | `var_directories` non-empty | The rows as today. |
| /var empty, collected | Storage section present, no `/var` directories | EmptyState, title "No /var directories recorded", body "No /var directory records in this snapshot." |
| /var empty, no data | No storage section | Same text as the Mount points no-data state. |
| Loading | Sections not yet fetched | Unchanged from today. |

**No empty-state text claims a probe ran.** When `findmnt` fails, the storage inspector returns partial data: fstab rows kept, and the mounted, LVM and `/var` lists empty because the later probes never ran (`crates/collect/src/inspectors/storage.rs`, near line 111). Refine still marks storage collected, from the section's presence alone (`crates/refine/src/projection/reference.rs`, near line 1060). The same holds for an absent `lvs`. The snapshot has no per-probe collected flag, so every text above says what the snapshot records, never what the scan found. These are copy changes only; no collection metadata is added.

## 6. Sidebar badge

The current rule (`process-docs/skills/refine-ui-badges.md`, fix `7fa28564`, backlog item `inspectah-reference-badges-show-a-count-the-spec-removed`, closed 2026-12-11): a reference section's badge is the grey, empty `ReferenceBadge`, `aria-hidden`, with no count and no accessible name. A count shows only where `decisionCount()` has a branch for a triage section.

Both sections are `is_triage: false`, so both get `ReferenceBadge` with no code change in the badge logic. Do not add a `decisionCount()` branch for either. The `/var` advisory rows are advisories, not decisions, and do not earn a count. The group header (`NavExpandable` title) carries no badge, as today for every multi-section group.

The backlog item's "Storage 80" symptom is already gone on `main`; this spec does not reintroduce it.

## 7. Keyboard Interaction and Focus

Nothing here adds a key binding. Existing bindings keep working and reach the new section, and opening either section puts focus where the reader can start from the heading.

| Key or action | Where | Result |
|---|---|---|
| `6` | Anywhere outside a text field | Jumps to the Storage group (group 6 of the visible groups: Packages, System Configuration, Services & Scheduling, Users & Identity, Network, Storage, Software & Files). `resolveGroupTarget` picks the first triage section or else the first section, so it opens Mount points. The Sidebar's auto-expand effect opens the group if it was collapsed. **Focus stays on the active sidebar link**, as for every number-key jump today (`keyboardNavRef` in `App.tsx`). |
| Tab / Shift+Tab | Sidebar | Storage group toggle, then Mount points, then /var directories, in DOM order (when expanded). |
| Enter / Space | Storage group toggle | Expands or collapses the group; collapse state persists in `localStorage` as for every group. |
| Click or Enter | Mount points or /var directories link | Opens the section; `aria-current="page"` moves to it. **Focus moves to the section's `h2`**, which carries `tabIndex={-1}`. The next Tab reaches the first row's detail button. |
| Back / Forward | Browser history | Opens the section in the URL hash. **Focus moves to the section's `h2`**, as for a sidebar link. |
| Global search pick | Anywhere | Opens the section, reveals the matching row and **focuses that row** (the existing pending-focus path). Each row has its own id (§ 11.3), so each is reachable on its own. |
| Tab | Main content | Moves through each row's detail button, group by group in DOM order. Rows themselves stay `tabIndex={-1}`, as today: they are focus targets for search reveal, not Tab stops. |
| Enter / Space | Detail button | Toggles the row detail; `aria-expanded` follows. |

**Why the heading and not the first row.** Today a section change focuses the first context row (`focusSectionContent` in `App.tsx`, near line 266), which puts the reading position after the heading and, on Mount points, after the intro line that explains the section. Starting at the `h2` lets a screen reader user hear the section name and read on into the intro.

**Scope.** `focusSectionContent` gets a branch for `storage` and `var_directories` only, placed before its context-row step, that focuses the `h2`. Every other section keeps today's focus target. `useModalFocusFallback` calls the same function when a dialog closes with nowhere to return to, so in these two sections that fallback also lands on the `h2`.

ContextList has no `j`/`k` roving navigation today, and this spec does not add it. When it does (§ 6.2 of the refine UI fix-up spec), it inherits unique ids from § 11.3.

## 8. ARIA Contract

- **Sidebar.** The group toggle is PatternFly's `NavExpandable` button with `aria-expanded`. Each section is a `NavItem` link with `aria-current="page"` when active. `ReferenceBadge` is `aria-hidden`, so a screen reader hears "Mount points, link" with no number.
- **Headings.** `h2` for the section, with `tabIndex={-1}` in these two sections (§ 7); `h3` for each group. Today `ContextList` renders subsection headings as `h4` under an `h2`, which skips a level; this spec moves them to `h3` (§ 11.2). Screen reader users move between groups with heading navigation.
- **Groups.** Each group is a `<section aria-labelledby="subsection-<id>">` holding a `role="list"` with `aria-label="<group name> context items"`, as `ContextList` does for subsections today. Each row is `role="listitem"`. The group name is the resolved one (§ 11.4).
- **Empty group line.** A `<p>` inside the group's `<section>`, after the heading, in place of the list. No `role="list"` with zero items: an empty list is announced as "list, 0 items", which says less than the sentence.
- **Intro line.** Plain text in reading order between the `h2` and the first group. No `aria-describedby` wiring: it is read in sequence and needs nothing more.
- **Detail button.** Its accessible name identifies its row: "Expand detail for /boot, fstab entries" and "Collapse detail for /boot, fstab entries" for a row in a group, "Expand detail for <title>" for a row in no group (every `/var` row). `aria-expanded` as today. The button is icon-only, so the name has no visible label to match. Two rows with the same title in one group (two swap lines with mount point `none`) share a name; the subtitle, read just before the button, tells them apart. This is a change to the shared `ContextItem`; § 11.2 lists the sections it reaches.
- **Ids.** The DOM ids `ContextItem` builds (`context-item-<id>`) become unique within the page once the row ids are unique (§ 11.3).

## 9. Responsive Behavior

Phones are not a target; narrow desktop widths are.

**Requirement.** At 1280 px wide with the Containerfile preview pane open (the default full layout) and at 1024 px, long mount paths, device ids (`/dev/disk/by-id/...`, `UUID=...`) and option strings wrap inside their row. Nothing truncates, the main content does not scroll sideways, and each row's detail button stays inside the list's width, reachable by Tab and by pointer.

Today the row does not guarantee this. `.inspectah-context-row__main` and `.inspectah-context-row__name` (`App.css`, near line 1045) are flex rows with no `flex-wrap`, and no rule breaks a long unbroken string, so a long device path pushes the row wider than its container. CSS changes, scoped to the context-row selectors:

- `.inspectah-context-row__name`: `flex-wrap: wrap`, so the subtitle drops under the title when both do not fit.
- The title span gets a class, `.inspectah-context-row__title`; it and `.inspectah-context-row__subtitle` take `overflow-wrap: anywhere` and `min-width: 0`.
- `.inspectah-context-row__detail`: `overflow-wrap: anywhere` (it is already `white-space: pre-wrap`).
- The detail button keeps its size: `flex: none` on `.inspectah-context-row__main > .inspectah-decision-row__expand-btn`, so the name column gives way, not the button. The button class is shared with `DecisionItem`; the selector leaves decision rows alone.

**Ripple.** These selectors serve every section `ContextList` renders (§ 11.2 lists them). A row that fits today renders the same; only a row that overflows today changes, from overflowing to wrapping.

- The groups stack vertically at every width, as subsections do today. No columns to collapse.
- In the overlay sidebar at narrow widths, the Storage group expands and collapses the same way as wider; the overlay's focus trap is unchanged.

## 10. PatternFly Components and Tokens Used

- `NavExpandable`, `NavItem`, `Badge isRead` (via `ReferenceBadge`): existing sidebar use.
- `Content component="p"` with `--pf-t--global--text--color--subtle` for the intro line and the empty-group line, as `UnmanagedFileList` and `LanguagePackageList` already do.
- `EmptyState` with `EmptyStateBody` for the whole-section empty states, as `ContextList` does today.
- `.inspectah-context-subsection` and `.inspectah-context-subsection__label` (`App.css`, near line 1086), reused as they are. They take spacing, font size, colour and border colour from PatternFly tokens, and carry three literal values: `font-weight: 600`, `letter-spacing: 0.08em` and a `1px` border width. This spec inherits those values unchanged; converting them to tokens is not part of this change.

The new CSS in § 9 uses keywords only (`wrap`, `anywhere`, `none`, `0`). No new tokens and no custom component. Checked: PatternFly has no "description list of groups" component that would fit better than the existing subsection pattern; `DescriptionList` is for key and value pairs on one object, not lists of objects.

**Ripple.** The `ContextList` changes (render a sent empty subsection, `h3` headings, per-section empty text, resolved names), the `ContextItem` button name and the context-row CSS reach every section that uses `ContextList`. Today Network, Kernel & Boot and the services reference section send subsections, and none ever sends an empty one (`subsections.push` in `crates/web/src/adapter.rs` is guarded by `!items.is_empty()` at every site), so their headings change only from `h4` to `h3`. The HTML report and `audit.md` are untouched.

## 11. Implementation Notes

### 11.1 Confirmed: no scan, snapshot or projection change

Read at `0bffe2364`:

- The snapshot keeps the groups apart: `StorageSection` (`crates/core/src/types/storage.rs:358`) has separate `fstab_entries`, `mount_points`, `lvm_info`, `var_directories` and `credential_refs`.
- The projection keeps them apart: `RefStorage` (`crates/refine/src/projection/types.rs:710`), built by `project_ref_storage` (`crates/refine/src/projection/reference.rs`).
- Only `web_storage_section` (`crates/web/src/adapter.rs:1741`) merges them into one `items` list, calling `var_directory_rows` (`adapter.rs:1851`) in the middle.

So no scan, snapshot, schema or projection change, and no `schema_version` bump. The wire DTO changes are in § 11.4.

### 11.2 Changes

**Server, `crates/web/src/adapter.rs`:**

1. `web_storage_section` builds subsections instead of `items`, with ids `fstab`, `mounted`, `lvm`, and `credentials` only when non-empty, and no `display_name` on any of them (§ 11.4). When all four sources are empty it sends no subsections, so `with_empty_reason` still sets `empty_reason`. Otherwise it sends the three mount subsections even when one is empty. It no longer calls `var_directory_rows`. The section's own `display_name` stays "Storage".
2. New `web_var_section(data: &RefStorage) -> ReferenceSection`: id `var_directories`, no `display_name`, `items` = `var_directory_rows(&data.var_directories)`.
3. `build_web_sections` adds `with_empty_reason(web_var_section(&ref_proj.storage), collected.storage)` right after Storage. Update its doc comment (it says "all 8 reference sections" and names `normalize_for_reference`, which no longer exists in `handlers.rs`) and the canonical-order test near `adapter.rs:2593`.
4. Row ids, § 11.3.

**Registry, `crates/pipeline/src/section_group.rs`:**

1. `SectionGroup::Storage.member_sections()` becomes `[storage, var_directories]`, both `is_triage: false`. `storage` keeps its label "Storage"; `var_directories` has none (§ 11.4).
2. `for_section` gains the new id: `"storage" | "var_directories" => Self::Storage`. Without it `var_directories` falls to `_ => Self::SystemConfig`, and the invariant test `member_section_ids_map_back_to_parent_group` fails. Add an explicit test that `var_directories` maps to `SectionGroup::Storage`, and add the id to the `web_section_ids_all_resolve` and `live_section_ids_are_not_retired` lists.
3. `has_actionable_sections` needs no change.

**Refine session, `crates/refine/src/session.rs`:** add `"var_directories"` to `VALID_SECTIONS` (near line 2507). Without it, `POST /api/viewed` with a `var_directories:` id is rejected as an unknown section. No context row marks itself viewed today, so this keeps the API contract whole rather than enabling a new interaction.

**Other places that enumerate section ids, checked:**

| Place | Change |
|---|---|
| `MainContent.tsx` `contextSectionIds` | Add `var_directories`. |
| `hooks/useKeyboard.ts` deprecated `SINGLE_HOST_SECTION_IDS` | Add `var_directories` after `storage`, so the fallback list matches the registry. |
| `GlobalSearch.tsx` `SECTION_LABELS` | § 11.5. |
| `adapter.rs` canonical-order test | Add `var_directories` after `storage`. |
| Batch toggle handler (`handlers.rs`) | None. It accepts only triage member sections as per-section slugs, so it rejects `var_directories` as it rejects `storage`. |
| URL hash validation (`App.tsx`) | None. It takes its section list from `/api/groups`. |
| HTML report (`render/report.rs`) and `audit.md` | None. They use their own ids and do not read `member_sections`. |
| Fleet sections (`aggregate_handlers.rs`) | None. The fleet builds only the sections it sends, and sends no `var_directories`. |

**UI, `crates/web/ui/src/`:**

1. New `catalog/sectionText.ts`: the React-side text for the new names, the intro line and the empty states (§ 11.4).
2. `MainContent.tsx`: the context heading resolves through the catalog first, then `SECTION_LABELS`, then the id; remove `SECTION_LABELS.storage`. For `storage` and `var_directories`, the `h2` takes `tabIndex={-1}`. Render the intro line for `storage` only. Pass the resolved section name and the per-section empty texts (§ 5) to `ContextList`.
3. `ContextList.tsx`: render every subsection the server sends; one with no items shows its heading and the "No entries recorded in this snapshot." line instead of a list. `hasAnyItems` counts rows across `items` and all subsections, not subsections. Subsection headings become `h3`, with text from the catalog by section and subsection id, else the server's `display_name`. List `aria-label`s and the generic empty title use the resolved names, not `section.display_name`. Accept optional empty-state title and body props, keyed by `empty_reason`, falling back to today's generic text. Pass each row's resolved group name to `ContextItem`.
4. `ContextItem.tsx`: an optional `groupName` prop. The detail button's `aria-label` becomes `` `${isExpanded ? "Collapse" : "Expand"} detail for ${item.title}` `` plus `` `, ${groupName}` `` when the row is in a group. This reaches every section `ContextList` renders: Compose, Network, Mount points, /var directories, Scheduled Tasks, Non-RPM Software, Kernel & Boot, and Security & Access Control. Rows in the Network and Kernel & Boot subsections gain their group name too. Tests on the old name: `components/__tests__/ContextItem.test.tsx` queries it four times with `/expand detail/i`, which still matches; tighten those to exact names. No Playwright spec and no other Vitest names the button. The shortcut overlay's "Expand/collapse detail" line describes the key, not the button, and stays.
5. `Sidebar.tsx`: each section's label resolves once through the catalog, then the server's `label`, then the id, and every use of `sec.label` reads the resolved name. Confirm the Storage group renders as `NavExpandable` with both reference badges.
6. `App.tsx`: the `focusSectionContent` branch from § 7.
7. `GlobalSearch.tsx`: § 11.5.
8. `components/aggregate/AggregateSidebar.tsx`: `sidebarGroups` reads `s.label ?? s.id`, since the field is now optional. The fleet never sends `var_directories`, so the fallback is not reached.
9. `hooks/useKeyboard.ts`: the list entry above.
10. `App.css`: the context-row rules from § 9.

### 11.3 Row ids: unique within each source

Today the fstab row for `/` and the live mount row for `/` both get `id: "/"` (`entry.mount_point` and `mp.target`). A separate `/var/log/audit` filesystem also collides with its own `/var` directory row. Within one source, two swap lines with mount point `none` share an id, and so do two byte-identical fstab lines, which the collector keeps as separate entries (`crates/collect/src/inspectors/storage.rs`, near lines 353 and 395). `ContextList` uses `key={item.id}`, `ContextItem` renders `id="context-item-<id>"`, `GlobalSearch` keys its search text by section and item id, and reveal looks the row up by its test id, so each collision is a duplicate React key, a duplicate DOM id, a lost search entry and a reveal that reaches only the first row.

**Each mount row id is the JSON encoding of an array: the source, the row's identity fields, and an occurrence index.** The web adapter computes it, with `serde_json`, in `web_storage_section`.

| Group | Id |
|---|---|
| fstab | `["fstab", <mount_point>, <n>]` |
| mounted | `["mount", <target>, <n>]` |
| LVM | `["lvm", <vg_name>, <lv_name>, <n>]` |
| credentials | `["cred", <mount_point>, <credential_path>, <n>]` |

- `<n>` is a number: how many earlier rows of the same source, in snapshot order, have equal identity fields. The first is `0`, a repeat is `1`, and so on. It is always present, so no id changes when a duplicate appears elsewhere in the list.
- JSON string encoding keeps field boundaries unambiguous, which joining with `:` does not: mount `/a` with credential `/b:/c` and mount `/a:/b` with credential `/c` encode differently. The same encoding already serves the units link rows and the instance timer ids.
- The ids depend only on the snapshot, so they are the same on every build of the same session.

The `/var` rows keep their ids, since their content is out of scope. Moving them to their own section removes the fstab-versus-`/var` collision, because only one section renders at a time.

So this change closes the duplicate case `inspectah-storage-rows-can-share-one-context-item-id` describes, for Storage. It does not address that item's second point, that path ids are poor CSS id fragments: no code builds a selector from a context row id, and reveal compares test ids as strings. If the item's `var:<path>` prefix is wanted, it belongs to the `/var` decision.

### 11.4 New names travel as keys

Anything new a person reads, a label included, is a stable wire key with its text in a catalog (Mark Russell, 2026-11-29). Here that applies to what this spec adds or renames: the "Mount points" name, the "/var directories" name and the four group names. Existing labels stay as they are.

**The keys are the ids the wire already carries.** A section's key is its id (`storage`, `var_directories`); a group's key is `<section id>.<subsection id>` (`storage.fstab`, `storage.mounted`, `storage.lvm`, `storage.credentials`). Both ids are already on the wire and already stable, so no key field is added beside them. What changes is that the text fields become optional, and the new entries leave them out.

| Field | Today | After | Left out for |
|---|---|---|---|
| Registry `SectionMeta.label` (`section_group.rs`) | `&'static str` | `Option<&'static str>` | `var_directories`. Every existing member keeps its label as `Some`, `storage` included. |
| `SectionMetaDto.label` (`/api/groups`, `web_types.rs`, built in `get_groups`, `handlers.rs` near line 1161) | `String` | `Option<String>`, `skip_serializing_if = "Option::is_none"` | `var_directories` |
| TypeScript `SectionMetaDto.label` (`api/types.ts`) | `label: string` | `label?: string` | |
| `ReferenceSection.display_name` (`/api/sections`, `web_types.rs`) | `String` | `Option<String>`, skipped when `None`; the `reference_section()` helper wraps its argument in `Some` | `var_directories`. `storage` keeps sending "Storage". |
| TypeScript `ReferenceSection.display_name` (`api/types.ts`) | `display_name: string` | `display_name?: string` | |
| `ContextSubsection.display_name` (`web_types.rs:145`) | `String` | `Option<String>`, skipped when `None` | the four Storage subsections. Network and Kernel & Boot keep theirs. |
| TypeScript `ContextSubsection.display_name` (`api/types.ts:636`) | `display_name: string` | `display_name?: string` | |

Rust and TypeScript change in one commit. Rust readers of the now-optional fields: `get_groups` copies the option through; the fleet's `registry_label` (`aggregate_handlers.rs`) takes the label of a section the fleet sends, every one of which has one, and fails loudly otherwise, as it does today for an id outside the registry. TypeScript readers: § 11.2 items 2, 3, 5, 7 and 8; `AggregateApp.tsx` copies `display_name` through unchanged.

**The React catalog.** `crates/web/ui/src/catalog/sectionText.ts` holds the text. It is React-side only, not the shared `catalog/en.json`, whose entries are reason and advisory messages that Rust renders too.

| Key | Text |
|---|---|
| `storage` | Mount points |
| `var_directories` | /var directories |
| `storage.fstab` | fstab entries |
| `storage.mounted` | Mounted at scan time |
| `storage.lvm` | LVM volumes |
| `storage.credentials` | Mount credentials |

The same module holds the intro line (§ 4.2) and the empty-state texts (§ 5), so every new sentence this spec adds sits in one place. It exports `sectionName(id, serverText?)` and `subsectionName(sectionId, subsection)`: the catalog text when there is an entry, else the server's text, else the id. In the single-host UI the catalog entry wins over the server's text, so `storage` reads "Mount points" although the server still sends "Storage".

### 11.5 Global search

- **Section names.** In single-host mode, a context section's result label resolves through `sectionName`, then `SECTION_LABELS`, then the server text. In fleet mode it is unchanged. `SECTION_LABELS.storage` (`GlobalSearch.tsx:58`) stays "Storage" for the fleet (§ 11.6); today it overrides the server's text (`:232`), so without this change mount results would keep reading "Storage".
- **Group names.** A result indexed from a subsection carries its group: the label reads "<section> · <group>", so the fstab `/` reads "Mount points · fstab entries" and the mounted `/` reads "Mount points · Mounted at scan time". Results from the Network and Kernel & Boot subsections gain their group names the same way. A top-level row's label is the section name alone, as today.
- **Every row reachable.** With unique ids (§ 11.3), each row has its own search entry and its own reveal target.
- **Existing test.** `src/__tests__/UnitsGlobalSearch.test.tsx` (near line 193) expects "Storage" for a row planted in the `storage` section's top-level items; it now expects "Mount points".

### 11.6 Fleet

The fleet's Storage section keeps the name "Storage". Its sidebar entry reads the registry label (`sidebarGroups` in `AggregateSidebar.tsx`), its heading reads the aggregate section's `display_name` (from `registry_label`), and global search in fleet mode reads `SECTION_LABELS`; none of them reads the new catalog, and the registry label for `storage` is unchanged. The fleet sidebar shows only sections the aggregate view sends, so `var_directories` does not appear there. Naming the fleet's fstab-only section "Mount points" is a future improvement (§ 16).

## 12. Acceptance cases

Each case is a test the implementation adds or updates.

**Rust, registry (`crates/pipeline/src/section_group.rs`):**
- `var_directories` maps to `SectionGroup::Storage`; `member_section_ids_map_back_to_parent_group` passes with the new member; the id is in `web_section_ids_all_resolve` and `live_section_ids_are_not_retired`.
- Storage's members are `storage` then `var_directories`, both non-triage; `storage`'s label is "Storage" and `var_directories` has none.

**Rust, refine session and API (`crates/refine/tests/session_test.rs`, `crates/web/tests/api_test.rs`):**
- A `var_directories:<id>` viewed id passes validation; an unknown section prefix is still rejected.
- `POST /api/viewed` with a `var_directories:` id returns 204, and `GET /api/viewed` returns it.
- `/api/groups`: the `var_directories` entry has no `label` key; every other entry keeps its label.

**Rust, adapter and `/api/sections` (`adapter.rs` tests, `api_test.rs`):**
- Nine sections in canonical order, `var_directories` right after `storage`. The tests that assert eight sections (`api_test.rs`, near line 2447) move to nine.
- Storage subsections in the fixed order `fstab`, `mounted`, `lvm`, then `credentials` only when non-empty; none has a `display_name`; `storage` has no top-level items; `var_directories` has no `display_name`.
- States: storage absent gives both sections `data_unavailable`; storage present and empty gives both `zero_drift`; mounts only gives a populated `storage` and a `zero_drift` `var_directories`; `/var` only gives a `zero_drift` `storage` and a populated `var_directories`; credentials only gives the three empty mount subsections and the credentials subsection.
- The `findmnt`-failure case: fstab rows kept, the `mounted` and `lvm` subsections sent empty, `var_directories` `zero_drift`.
- Row ids: two fstab lines with mount point `none` get distinct ids; two byte-identical fstab lines get distinct ids; the fstab `/` and the mounted `/` differ; the colon credential pair from § 11.3 differs; two builds of the same session give equal ids.
- The `/boot` lookup that reads flat storage items (`api_test.rs`, near line 3124) reads the `fstab` subsection.

**Existing `/var` regressions, retargeted with their assertions unchanged:**
- The contract helper (`crates/web/tests/contract_snapshots.rs`, near line 529) and the live decision and export helper (`crates/web/tests/decision_surface_test.rs`, near line 327) read the `/var` rows from `var_directories`, not `storage`.
- The "all sections populated" fixture (`contract_snapshots.rs`, near line 281, asserted near line 969) has fstab data only in its storage input; it gains a `/var` directory so `var_directories` is populated too.
- Contract snapshots are reviewed and accepted with the new section, subsections and ids.

**Vitest:**
- `ContextList`: an empty subsection renders its heading and the empty line with no `role="list"`; subsection headings are `h3` (`components/__tests__/ContextList.test.tsx`, near line 156, asserts `h4` today); `hasAnyItems` counts rows across items and subsections; the per-section empty title and body show for `zero_drift` and `data_unavailable`, and the generic text otherwise; a subsection with no `display_name` takes its heading from the catalog.
- `MainContent`: Mount points renders its `h2` and the intro line, and no intro when empty; /var directories renders its `h2` and no intro; both `h2`s carry `tabIndex={-1}`.
- Sidebar: the Storage group renders as `NavExpandable` with "Mount points" and "/var directories", each with the grey badge and no count.
- Catalog: every key in § 11.4 resolves; every section without a `label` in the recorded groups fixtures has a catalog entry.
- `ContextItem`: the exact names "Expand detail for /boot, fstab entries" and "Collapse detail for /boot, fstab entries", and "Expand detail for <title>" for a row in no group.
- Focus: opening Mount points or /var directories from the sidebar focuses its `h2`, and the next Tab reaches the first detail button; key `6` with the Storage group collapsed opens Mount points with focus on the active sidebar link; another context section still focuses its first row.
- Global search: the fstab `/` and the mounted `/` results read "Mount points · fstab entries" and "Mount points · Mounted at scan time", and each pick focuses its own row; the two swap rows are reached independently; a `/var` row's result reads "/var directories"; `UnitsGlobalSearch.test.tsx` expects "Mount points".
- The tests that take `/var` rows from `storage` (`components/__tests__/ContextItem.test.tsx`, near line 34; `components/__tests__/DispositionControl.consumers.test.tsx`, near line 273) take them from `var_directories`.

**Playwright and axe:**
- `e2e/sections.spec.ts`: the reference section labels become "Network", "Mount points" and "/var directories".
- The `/var` advisory axe test (`e2e/a11y.spec.ts`, near line 217) moves to the /var directories section.
- New, against the recorded mount fixture below: the three groups render in order with the empty LVM line; a detail button expands its row; axe on Mount points collapsed and with a row expanded; search reveal of the fstab `/` and the mounted `/`, each focusing its own row; key `6` with the Storage group collapsed; `#var_directories` survives Back, Forward and reload, as in `e2e/history.spec.ts`; a sidebar click focuses the `h2`.
- Wrapping: at 1280 by 800 with the Containerfile pane open, and at 1024 by 768, the main content has no horizontal overflow, and the detail button of the row with the longest device path lies inside the list's box and takes focus by Tab.

**Fixtures:**
- Re-record the `*.groups.json` fixtures and `row-families.sections.json` under `src/__tests__/fixtures/system-tuning/` (`UPDATE_SYSTEM_TUNING_FIXTURES=1`, see `crates/web/tests/system_tuning_fixtures_test.rs`). The row-families Storage section holds only `/var` rows today; they move to `var_directories`. Playwright shares the recorded groups response (`e2e/helpers/mock-api.ts`), so nothing is edited by hand.
- A new recorded session, `mounts`, in the same test file: fstab `/` and `/boot`, two swap lines with mount point `none`, one byte-identical repeated line, a `noauto` CIFS mount with `credentials=` and a long option string, and a device given by a long `/dev/disk/by-id/` path; mounted `/` and `/boot`; no LVM volumes, so the empty-group line is covered end to end.
- The fixture round-trip and structure checks (`crates/web/tests/fixture_round_trip_test.rs`, `crates/web/tests/fixture_structure_test.rs`) pass on the re-recorded files.

**Release lane.** The implementation runs the release-lane checks: the UI build, Vitest, the touched Playwright specs with axe, and the Rust gates through the pre-commit hook. It adds a user-visible CHANGELOG entry under `[Unreleased]`: Storage now lists mount points only, grouped by source, and the `/var` rows have a section of their own in the Storage group.

## 13. Edge Cases

- **Many mounts** (a database host with 30 LVs and matching fstab lines): each group is a plain list; nothing paginates or truncates. Global search finds any row by mount point, device or volume name.
- **A mount in fstab that was not mounted at scan time** (`noauto`, a failed network mount): it shows in fstab entries and not in mounted at scan time. The two groups disagreeing is information, and the layout keeps it visible.
- **Live mounts with no fstab line** (systemd mount units, autofs): they show only under mounted at scan time.
- **Swap**: shows as its fstab line with mount point `none` or `swap`, as today. Two swap lines are two rows with distinct ids (§ 11.3).
- **A repeated fstab line**: two rows, distinct ids, both reachable from search.
- **`findmnt` failed during the scan**: fstab rows show; mounted at scan time and LVM volumes show their empty line; /var directories shows its collected-empty state. No text claims the probes ran (§ 5).
- **Credential row for a mount not in fstab**: cannot happen today; the collector only parses `credentials=` from fstab lines. If a later source adds one, the row still renders under Mount credentials with its own mount point.
- **Storage collected, `/var` walk empty but mounts present** (or the reverse): each section shows its own state; one never borrows the other's empty state.
- **Storage group collapsed and the user presses `6`**: the auto-expand effect opens it, as for every multi-section group.
- **A very long device path or option string**: it wraps inside its row (§ 9).

## 14. Strongest case against this design

**The argument.** Three stacked lists repeat themselves. On most hosts `/` appears in fstab entries and again in mounted at scan time, with the same device and type, and LVM volumes repeat the same names a third time as `rhel-root`, `rhel-home`. A single table keyed by mount point, with columns for configured, mounted, device, type and backing volume, would hold the same facts in fewer rows and would show at a glance which mounts are configured but not live. Grouping by source reflects how the scan collected the data, not how a reader plans a deployment.

Against the `/var` placement: keeping `/var` as a sibling under the Storage group heading is a weaker separation than a group of its own, and a reader who opens Storage still meets the /var directories entry one line below.

**Why this spec does not do it now.** A merged table is a new component with a join rule (fstab by mount point, live mounts by target, LVM by device mapper path), and the join has edge cases of its own: bind mounts, `UUID=` and `LABEL=` sources, a volume mounted twice. That is more than one round, and it is a projection decision, not a presentation one. The grouped list reuses `ContextList` and the subsection pattern with no new component, and it is the UX review's proposal.

**Evidence that would change it.** Real scans where the fstab and live groups are mostly the same rows (for example, more than two thirds of mount rows appear in both) would make the merged table the better next step. Measure it on the RHEL 9 and RHEL 10 validation hosts. For the `/var` placement: if the `/var` decision takes the migration framing, the member moves to Software & Files, after `unmanaged_files`, which is one registry line and its `for_section` arm; if it drops the feature, Storage returns to a single entry.

## 15. Must have now

1. Mount points section with the three mount groups and the conditional credentials group, the intro line and the empty states (§ 3 to § 5).
2. The `/var` rows in their own section, content unchanged (§ 3.3).
3. Registry member, `for_section` arm and sidebar entry, reference badges on both; `var_directories` in `VALID_SECTIONS` and the other id lists (§ 3.1, § 6, § 11.2).
4. Row ids unique within each source (§ 11.3).
5. New names as keys, the optional text fields and the React catalog (§ 11.4).
6. `ContextList`: render sent empty subsections, `h3` headings, per-section empty text, resolved names (§ 11.2).
7. Detail button names that identify their row (§ 8, § 11.2).
8. Focus on the `h2` when either section opens from the sidebar or history (§ 7).
9. Global search names and group labels (§ 11.5).
10. Row wrapping at narrow desktop widths (§ 9).

## 16. Future improvements

- The merged mount table (§ 14), if the measurement supports it.
- The fleet's fstab-only Storage section takes the "Mount points" name from the catalog (§ 11.6).
- Counts in group headings ("fstab entries (6)"). Inventory counts on the page, not a sidebar badge; they would apply to every subsection, so they are a separate change.
- The HTML report's Storage section (`crates/pipeline/templates/report/storage.html`) still shows the unbacked `/var` advisory under Storage, and `audit.md` lists `/var` directories in its storage group. Both should follow the `/var` decision once it is made, not this spec.
- Moving Mount credentials to Secrets once Secrets has a renderer.
- Pointing remote mounts at `kickstart-suggestion.ks`, which already lists NFS and CIFS mounts as deploy-time comments.
- Token conversion for the literal values in `.inspectah-context-subsection__label` (§ 10).

## 17. Related

- `inspectah-storage-lists-stock-mounts-and-volumes-and-states-no-purpose`: the item this spec answers.
- `inspectah-var-provisioning-is-dominated-by-stock-directories`: the open `/var` decision; this spec leaves it free.
- `inspectah-storage-rows-can-share-one-context-item-id`: closed for Storage by § 11.3.
- `inspectah-reference-badges-show-a-count-the-spec-removed`: closed; the badge rule § 6 follows.
- `inspectah-refine-sections-reorg`: the wider decision-surface versus reference reorganization; this spec is one instance of it and does not pre-empt the rest.
- `process-docs/skills/refine-ui-badges.md`: the badge rule.
- `process-docs/skills/catalog.md`: the shared reason and advisory catalog, which this spec does not extend.
- `process-docs/specs/proposed/2026-10-26-refine-ui-fixup.md`: § 6.2 roving navigation, which will rely on unique row ids.
