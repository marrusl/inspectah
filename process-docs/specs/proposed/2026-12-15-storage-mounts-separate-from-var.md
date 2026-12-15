# Storage: Mount Points Only, with the /var Rows in a Section of Their Own

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-15 |
| Status | Proposed. § 2 lists the questions that need a decision. |
| Scope | The single-host refine UI. The Storage section becomes a read-only list of mount points under three groups (fstab, mounted at scan time, LVM). The `/var` rows leave it, unchanged, for a section of their own. The mount row ids are namespaced by source. The web adapter, the section registry, the sidebar, `ContextList` and `MainContent` change. |
| Out of scope | What the `/var` rows say, which rows exist, and whether the feature stays: that is the open decision on `inspectah-var-provisioning-is-dominated-by-stock-directories`. The scan, the snapshot, the refine projection, the export, the HTML report and `audit.md`. The fleet view, whose Storage section already holds fstab rows only (`build_reference_sections`, `crates/web/src/aggregate_handlers.rs`). |
| Decision it implements | The storage mounts are separated from the `/var` information (Mark Russell, 2026-12-15). The section's original goal was "just to show mount points as r/o info" (Mark Russell, 2026-11-18). |
| Backlog item | `inspectah-storage-lists-stock-mounts-and-volumes-and-states-no-purpose`. Touches `inspectah-storage-rows-can-share-one-context-item-id` (§ 11.3). |
| Verified | Code read at inspectah `0bffe2364` (2026-12-15). The line numbers the backlog item gives from `a08c31268` still hold on `0bffe2364`. Line numbers are a convenience; the symbol name is the identifier. Nothing was run for this spec, and no row counts were measured for it. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 1. Purpose

Storage today is one flat list of about 80 rows on a real RHEL 10.2 scan: fstab entries, live mounts, LVM volumes, a `/var` summary row, the `/var` advisory and inventory rows, then mount credential references, all under one heading. About 65 of the rows are `/var` paths. Nothing on the page says what the section is for, so a reader asks why these paths are listed and what they are meant to do with them.

The section's job is narrower than its contents: show how the scanned host mounted its filesystems, as read-only information for planning the deployment. This spec makes Storage do that job and nothing else, and moves the `/var` rows, as they are, to one place of their own, so the later `/var` decision changes that place and nothing in Storage.

## 2. Open questions for Mark

Each has a recommendation. The spec is written to the recommendation; § 9 says what changes under the alternatives.

### Q1. Where the `/var` rows go

| Option | What the reader sees | For | Against |
|---|---|---|---|
| **A. Second section in the Storage sidebar group** (recommended) | The sidebar's Storage group expands to two entries: "Mount points" and "/var directories". | Number keys do not move: Storage stays group 6 and its key opens Mount points. The rows stay near where readers found them. Dropping the feature later is one registry line, and the group goes back to a single entry. Adding a member section touches no exhaustive match: the HTML report and `audit.md` do not read `member_sections`. | The two still share a group heading, so a reader may feel they are separated less than the decision intends. The Storage entry gains a disclosure level. |
| B. A new top-level sidebar group, "/var" | A new group after Storage. | The clearest separation. | A new `SectionGroup` variant reaches the exhaustive matches in `crates/pipeline/src/render/audit.rs` (`collect_group_advisories` and the group loop), so the audit grouping changes too. Software & Files moves from key 7 to key 8, which breaks a learned key. A top-level entry for a feature whose future is undecided. |
| C. A section in the Software & Files group, after Unmanaged Files | "/var directories" listed with the other file-discovery sections. | Fits the "data under /var: plan its migration" framing the image-mode and strategy reviews recommend. No key moves. | It puts a reference section among triage sections and presumes the outcome of the open `/var` decision, which this spec must not do. |

**Confidence: recommendation**, not strong. A is the cheapest move that keeps every learned key and leaves the `/var` decision free. If Mark takes the migration framing for `/var`, C becomes the better home and the move is one registry line (§ 12).

### Q2. Where the mount credential rows go

A credential row today says that an fstab mount names a credentials file (`credentials=/etc/myapp/cifs.creds`, parsed from the mount options by the storage collector). The scan also raises a redaction finding for it.

| Option | For | Against |
|---|---|---|
| **A. A fourth group in Mount points, "Mount credentials", shown only when it has rows** (recommended) | A credential belongs to a mount, and the reader planning mounts is the reader who must supply it at deploy time. No new section. | It is the one group that implies something to do, inside a section that says nothing needs a decision. The intro line (§ 4.2) stays true, because the thing to do is outside refine. |
| B. Fold into the fstab row of its mount | Fewest rows. The fstab row's detail already shows `credentials=` in its options. | The credential stops being findable as its own row in search. The fstab subtitle would need a new server-built string. |
| C. The Secrets section | Where a credential most belongs. | The Secrets group is hidden in refine until it has a renderer (Mark Russell, 2026-12-11, `HIDDEN_GROUP_SLUGS` in `crates/web/ui/src/hooks/useGroups.ts`). Not available in one round. |

**Confidence: recommendation.** A keeps today's row content and costs one subsection. C is the better end state once Secrets renders; then the group moves there.

### Q3. Whether the stock rows stay

`/`, `/boot`, `/boot/efi` and swap are rows the export cannot act on: bootc and the installer own them.

**Recommendation: keep them** (confidence: strong recommendation).

- Once the section is read-only, every row in it is one the export does not act on, so the stock rows no longer stand out as undone work. The reason to drop them was that they read as work; the intro line and the empty badge remove that.
- The partition layout is what a reader plans the install from: the size of `/boot`, whether there is swap, whether `/home` is its own volume. A host that puts `/home` or `/var/log/audit` on its own LV is a host whose layout matters, and the stock rows are the context that makes that readable.
- Dropping them needs a rule for what is stock, and the rule is not obvious: a separate `/home` LV is a default on some installs and a choice on others. A filter that guesses wrong hides a row with no trace, which is worse than a row of reference noise.
- Density: they are three to five rows of a list now under a dozen. Removing them saves little and costs the whole picture.

## 3. Composition

### 3.1 Sidebar

```
Storage                          (group, NavExpandable, expanded by default)
  Mount points        [grey]     section id `storage`
  /var directories    [grey]     section id `var_directories`
```

- The section id `storage` is kept for the mount points section. Only its label changes, from "Storage" to "Mount points". The group keeps its label "Storage" and its slug `storage-group`.
- `var_directories` is a new member of `SectionGroup::Storage` in `member_sections` (`crates/pipeline/src/section_group.rs`), `is_triage: false`, listed second.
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

A React-side string in `MainContent`, keyed on the section id. It makes no claim about what the export does with `/etc/fstab`, which this spec did not verify.

## 5. States

| State | Condition | What shows |
|---|---|---|
| Populated | At least one mount group or the credentials group has rows | Intro line, then the three mount groups in order, each with its rows or its empty line, then Mount credentials if it has rows. |
| One mount group empty | e.g. no LVM | The group heading shows, followed by one line in subtle text: "None found by the scan." Not a list and not an EmptyState. |
| Credentials empty | No `credentials=` option on any mount | The Mount credentials group is not rendered. Unlike the mount groups, its absence is the normal case and a heading on every host would be noise. |
| Whole section empty, scanned | Storage collected, every group empty (`empty_reason: "zero_drift"`) | Intro line is not shown. EmptyState, title "No mounts recorded", body "The scan found no fstab entries, mounted filesystems or LVM volumes." |
| Whole section empty, not scanned | No storage section in the snapshot (`empty_reason: "data_unavailable"`) | EmptyState, title "Storage was not scanned", body "This snapshot has no storage data." |
| /var populated | `var_directories` non-empty | The rows as today. |
| /var empty, scanned | Storage collected, no `/var` directories | EmptyState, title "No /var directories recorded", body "The scan found no /var directories to report." |
| /var empty, not scanned | No storage section | Same text as the Mount points not-scanned state. |
| Loading | Sections not yet fetched | Unchanged from today. |

"None found by the scan" is worded so it stays true when a probe found nothing because it could not run (for example `lvs` absent): the snapshot has no per-group collected flag, so the UI cannot say more.

## 6. Sidebar badge

The current rule (`process-docs/skills/refine-ui-badges.md`, fix `7fa28564`, backlog item `inspectah-reference-badges-show-a-count-the-spec-removed`, closed 2026-12-11): a reference section's badge is the grey, empty `ReferenceBadge`, `aria-hidden`, with no count and no accessible name. A count shows only where `decisionCount()` has a branch for a triage section.

Both sections are `is_triage: false`, so both get `ReferenceBadge` with no code change in `Sidebar.tsx`. Do not add a `decisionCount()` branch for either. The `/var` advisory rows are advisories, not decisions, and do not earn a count. The group header (`NavExpandable` title) carries no badge, as today for every multi-section group.

The backlog item's "Storage 80" symptom is already gone on `main`; this spec does not reintroduce it.

## 7. Keyboard Interaction

Nothing here adds a key binding. The contract is that existing bindings keep working and reach the new section.

| Key | Where | Result |
|---|---|---|
| `6` | Anywhere outside a text field | Jumps to the Storage group (group 6 of the visible groups: Packages, System Configuration, Services & Scheduling, Users & Identity, Network, Storage, Software & Files). `resolveGroupTarget` picks the first triage section or else the first section, so it opens Mount points. The Sidebar's auto-expand effect opens the group if it was collapsed. Unchanged key, unchanged destination. |
| Tab / Shift+Tab | Sidebar | Storage group toggle, then Mount points, then /var directories, in DOM order (when expanded). |
| Enter / Space | Storage group toggle | Expands or collapses the group; collapse state persists in `localStorage` as for every group. |
| Enter | Mount points or /var directories link | Opens the section; `aria-current="page"` moves to it. |
| Tab | Main content | Moves through each row's expand button, group by group in DOM order. Rows themselves stay `tabIndex={-1}`, as today: they are focus targets for search reveal and the focus-first-item path, not Tab stops. |
| Enter / Space | Expand button | Toggles the row detail; `aria-expanded` follows. |
| Global search | Anywhere | Mount and `/var` rows are indexed under their own section ids (GlobalSearch already walks `subsections`), so a result opens the right section and reveals the row. |

ContextList has no `j`/`k` roving navigation today, and this spec does not add it. When it does (§ 6.2 of the refine UI fix-up spec), it inherits unique ids from § 11.3.

## 8. ARIA Contract

- **Sidebar.** The group toggle is PatternFly's `NavExpandable` button with `aria-expanded`. Each section is a `NavItem` link with `aria-current="page"` when active. `ReferenceBadge` is `aria-hidden`, so a screen reader hears "Mount points, link" with no number.
- **Headings.** `h2` for the section, `h3` for each group. Today `ContextList` renders subsection headings as `h4` under an `h2`, which skips a level; this spec moves them to `h3` (§ 11.2). Screen reader users move between groups with heading navigation.
- **Groups.** Each group is a `<section aria-labelledby="subsection-<id>">` holding a `role="list"` with `aria-label="<group name> context items"`, as `ContextList` does for subsections today. Each row is `role="listitem"`.
- **Empty group line.** A `<p>` inside the group's `<section>`, after the heading, in place of the list. No `role="list"` with zero items: an empty list is announced as "list, 0 items", which says less than the sentence.
- **Intro line.** Plain text in reading order between the `h2` and the first group. No `aria-describedby` wiring: it is read in sequence and needs nothing more.
- **Ids.** The DOM ids `ContextItem` builds (`context-item-<id>`) become unique within the page once the row ids are namespaced (§ 11.3).

## 9. Responsive Behavior

Phones are not a target; narrow desktop widths are.

- The groups stack vertically at every width, as subsections do today. No columns to collapse.
- At narrow widths the row subtitle wraps under the title, as `.inspectah-context-row` already does. Long device paths (`/dev/mapper/...`, `UUID=...`) wrap at the existing break rules; nothing truncates.
- In the overlay sidebar at narrow widths, the Storage group expands and collapses the same way as wider; the overlay's focus trap is unchanged.

## 10. PatternFly Components and Tokens Used

- `NavExpandable`, `NavItem`, `Badge isRead` (via `ReferenceBadge`): existing sidebar use.
- `Content component="p"` with `--pf-t--global--text--color--subtle` for the intro line and the empty-group line, as `UnmanagedFileList` and `LanguagePackageList` already do.
- `EmptyState` with `EmptyStateBody` for the whole-section empty states, as `ContextList` does today.
- `.inspectah-context-subsection` and `.inspectah-context-subsection__label` (`App.css`), which already use PatternFly tokens for spacing, size, weight, colour and border.

No new tokens, no custom component, no hard-coded values. Checked: PatternFly has no "description list of groups" component that would fit better than the existing subsection pattern; `DescriptionList` is for key and value pairs on one object, not lists of objects.

**Ripple.** The `ContextList` changes (render a sent empty subsection, `h3` headings, an optional per-section empty text) reach every section that uses `ContextList`. Today Network, Kernel & Boot and the services reference section send subsections, and none ever sends an empty one (`subsections.push` in `crates/web/src/adapter.rs` is guarded by `!items.is_empty()` at every site), so their output changes only from `h4` to `h3`. The HTML report and `audit.md` are untouched.

## 11. Implementation Notes

### 11.1 Confirmed: an adapter, registry and UI change only

Read at `0bffe2364`:

- The snapshot keeps the groups apart: `StorageSection` (`crates/core/src/types/storage.rs:358`) has separate `fstab_entries`, `mount_points`, `lvm_info`, `var_directories` and `credential_refs`.
- The projection keeps them apart: `RefStorage` (`crates/refine/src/projection/types.rs:710`), built by `project_ref_storage` (`crates/refine/src/projection/reference.rs`).
- Only `web_storage_section` (`crates/web/src/adapter.rs:1741`) merges them into one `items` list, calling `var_directory_rows` (`adapter.rs:1851`) in the middle.

So no scan, snapshot, schema or projection change, and no `schema_version` bump.

### 11.2 Changes

**Server, `crates/web/src/adapter.rs`:**

1. `web_storage_section` builds subsections instead of `items`: `fstab` ("fstab entries"), `mounted` ("Mounted at scan time"), `lvm` ("LVM volumes"), and `credentials` ("Mount credentials") only when non-empty. When all four sources are empty it sends no subsections, so `with_empty_reason` still sets `empty_reason`. Otherwise it sends the three mount subsections even when one is empty. It no longer calls `var_directory_rows`.
2. New `web_var_section(data: &RefStorage) -> ReferenceSection`: id `var_directories`, display name "/var directories", `items` = `var_directory_rows(&data.var_directories)`.
3. `build_web_sections` adds `with_empty_reason(web_var_section(&ref_proj.storage), collected.storage)` right after Storage. Update its doc comment (it says "all 8 reference sections" and names `normalize_for_reference`, which no longer exists in `handlers.rs`) and the canonical-order test near `adapter.rs:2593`.
4. Row ids, § 11.3.

**Registry, `crates/pipeline/src/section_group.rs`:** `SectionGroup::Storage.member_sections()` becomes `[storage "Mount points", var_directories "/var directories"]`, both `is_triage: false`. `for_section` and `has_actionable_sections` need no change.

**UI, `crates/web/ui/src/`:**

1. `MainContent.tsx`: add `var_directories` to `contextSectionIds` and to `SECTION_LABELS` ("/var directories"); `storage` label becomes "Mount points". Render the intro line (§ 4.2) for `storage` only, above `ContextList`, when the section has any rows. Pass the per-section empty texts (§ 5) to `ContextList`.
2. `ContextList.tsx`: render every subsection the server sends; one with no items shows its heading and the "None found by the scan." line instead of a list. `hasAnyItems` counts rows across `items` and all subsections, not subsections. Subsection headings become `h3`. Accept optional empty-state title and body props, keyed by `empty_reason`, falling back to today's generic text.
3. `hooks/useKeyboard.ts`: add `var_directories` after `storage` in the deprecated `SINGLE_HOST_SECTION_IDS`, so the fallback list matches the registry.
4. `Sidebar.tsx`: no change expected; it renders whatever the groups endpoint sends. Confirm the Storage group renders as `NavExpandable` with both reference badges.

**Tests and fixtures to expect:** the `*.groups.json` fixtures under `src/__tests__/fixtures/` and the e2e fixtures that carry the Storage group gain the new member and the "Mount points" label; adapter tests that read `section.items` for storage read subsections or the new section; `a11y.spec.ts` should cover the Mount points page with populated and empty groups.

**Wire text and translation.** The server sends four new subsection display names and one section display name. They are short labels sent the same way the Network and Kernel & Boot subsection names already are, not sentences. The intro line and every empty-state text are React-side. No new server prose. If the translation work moves subsection labels to a catalog, these four move with the rest.

**Fleet.** The fleet Storage section takes its display name from the registry (`registry_label` in `aggregate_handlers.rs`), so it will read "Mount points". That is accurate: it holds fstab rows only. The fleet sidebar shows only sections the aggregate view sends (`sidebarGroups` in `AggregateSidebar.tsx`), so `var_directories` does not appear there. No fleet change is needed.

### 11.3 Row ids: closes the duplicate-id case in Storage

Today the fstab row for `/` and the live mount row for `/` both get `id: "/"` (`entry.mount_point` and `mp.target`). A separate `/var/log/audit` filesystem also collides with its own `/var` directory row. `ContextList` uses `key={item.id}` and `ContextItem` renders `id="context-item-<id>"`, so both are duplicate React keys and duplicate DOM ids.

Namespace the mount ids by source:

| Group | Id today | New id |
|---|---|---|
| fstab | `<mount_point>` | `fstab:<mount_point>` |
| mounted | `<target>` | `mount:<target>` |
| LVM | `<vg>/<lv>` | `lvm:<vg>/<lv>` |
| credentials | `<credential_path>` | `cred:<mount_point>:<credential_path>` |

The `/var` rows keep their ids, since their content is out of scope. Moving them to their own section removes the fstab-versus-`/var` collision in one list, because only one section renders at a time.

So this change closes the duplicate case `inspectah-storage-rows-can-share-one-context-item-id` describes, for Storage. It does not address that item's second point, that path ids are poor CSS id fragments. No code queries a context row by `#id` today, and namespacing with `:` does not make an id selector-safe either. If the item's `var:<path>` prefix is wanted, it belongs to the `/var` decision.

## 12. If Mark decides otherwise

- **Q1 = B (own group):** add a `SectionGroup::Var` variant instead of a second member, and handle it in the exhaustive matches in `audit.rs` (an empty arm keeps `audit.md` unchanged). Software & Files moves to key 8. Everything else in § 11 holds.
- **Q1 = C (Software & Files):** move the `var_directories` member to `SectionGroup::Software`, after `unmanaged_files`. Storage stays a single-entry group, rendered as a plain `NavItem` labelled "Mount points".
- **Q2 = B (fold into fstab):** drop the `credentials` subsection; append the credential path to the matching fstab row's detail. **Q2 = C:** blocked until Secrets renders.
- **Q3 = drop stock rows:** needs a definition of stock and a test per definition; that is a second spec, not a change to this one.

## 13. Edge Cases

- **Many mounts** (a database host with 30 LVs and matching fstab lines): each group is a plain list; nothing paginates or truncates. Global search finds any row by mount point, device or volume name.
- **A mount in fstab that was not mounted at scan time** (`noauto`, a failed network mount): it shows in fstab entries and not in mounted at scan time. The two groups disagreeing is information, and the layout keeps it visible.
- **Live mounts with no fstab line** (systemd mount units, autofs): they show only under mounted at scan time.
- **Swap**: shows as its fstab line with mount point `none` or `swap`, as today.
- **Credential row for a mount not in fstab**: cannot happen today; the collector only parses `credentials=` from fstab lines. If a later source adds one, the row still renders under Mount credentials with its own mount point.
- **Storage collected, `/var` walk empty but mounts present** (or the reverse): each section shows its own state; one never borrows the other's empty state.
- **Storage group collapsed and the user presses `6`**: the auto-expand effect opens it, as for every multi-section group.

## 14. Strongest case against this design

**The argument.** Three stacked lists repeat themselves. On most hosts `/` appears in fstab entries and again in mounted at scan time, with the same device and type, and LVM volumes repeat the same names a third time as `rhel-root`, `rhel-home`. A single table keyed by mount point, with columns for configured, mounted, device, type and backing volume, would hold the same facts in fewer rows and would show at a glance which mounts are configured but not live. Grouping by source reflects how the scan collected the data, not how a reader plans a deployment.

Against the `/var` placement: keeping `/var` as a sibling under the Storage group heading is a weaker separation than Mark asked for, and a reader who opens Storage still meets the `/var` rows one line below.

**Why this spec does not do it now.** A merged table is a new component with a join rule (fstab by mount point, live mounts by target, LVM by device mapper path), and the join has edge cases of its own: bind mounts, `UUID=` and `LABEL=` sources, a volume mounted twice. That is more than one round, and it is a projection decision, not a presentation one. The grouped list reuses `ContextList` and the subsection pattern with no new component, and it is the UX review's proposal.

**Evidence that would change it.** Real scans where the fstab and live groups are mostly the same rows (for example, more than two thirds of mount rows appear in both) would make the merged table the better next step. Measure it on the RHEL 9 and RHEL 10 validation hosts. For the `/var` placement: Mark choosing the migration framing for `/var` moves it to Software & Files (§ 12), and Mark dropping the feature returns Storage to a single entry with no further work.

## 15. Must have now

1. Mount points section with the three mount groups and the conditional credentials group, the intro line and the empty states (§ 3 to § 5).
2. The `/var` rows in their own section, content unchanged (§ 3.3).
3. Registry member and sidebar entry, reference badges on both (§ 3.1, § 6).
4. Namespaced mount row ids (§ 11.3).
5. `ContextList`: render sent empty subsections, `h3` headings, per-section empty text (§ 11.2).

## 16. Future improvements

- The merged mount table (§ 14), if the measurement supports it.
- The expand button's accessible name is "Expand detail" on every row, so a screen reader user tabbing through the list hears the same name repeatedly. Naming it after the row ("Expand detail for /boot") is a one-line change in `ContextItem.tsx`, but it reaches every context section and their tests, so it is left out of this change.
- Counts in group headings ("fstab entries (6)"). Inventory counts on the page, not a sidebar badge; they would apply to every subsection, so they are a separate change.
- The HTML report's Storage section (`crates/pipeline/templates/report/storage.html`) still shows the unbacked `/var` advisory under Storage, and `audit.md` lists `/var` directories in its storage group. Both should follow the `/var` decision once it is made, not this spec.
- Moving Mount credentials to Secrets once Secrets has a renderer (Q2 = C).
- Pointing remote mounts at `kickstart-suggestion.ks`, which already lists NFS and CIFS mounts as deploy-time comments.

## 17. Related

- `inspectah-storage-lists-stock-mounts-and-volumes-and-states-no-purpose`: the item this spec answers.
- `inspectah-var-provisioning-is-dominated-by-stock-directories`: the open `/var` decision; this spec leaves it free.
- `inspectah-storage-rows-can-share-one-context-item-id`: closed for Storage by § 11.3.
- `inspectah-reference-badges-show-a-count-the-spec-removed`: closed; the badge rule § 6 follows.
- `inspectah-refine-sections-reorg`: the wider decision-surface versus reference reorganization; this spec is one instance of it and does not pre-empt the rest.
- `process-docs/skills/refine-ui-badges.md`: the badge rule.
- `process-docs/specs/proposed/2026-10-26-refine-ui-fixup.md`: § 6.2 roving navigation, which will rely on unique row ids.
