// e2e/helpers/not-carried-rows.ts
//
// Not-carried rows and the notice the server sends for them, as the
// projection contract in process-docs/skills/not-carried-auto-packages.md
// (Refine projection contract) describes. Shared by the Not carried flow and
// the Export dialog's accessibility scans.

export const FIREWALLD = {
  item_id: { kind: "Package", key: { name: "firewalld", arch: "noarch" } },
  display_name: "firewalld",
  source_repo: "baseos",
  enabled_units: ["firewalld.service"],
  owns_enabled_unit: true,
  changed_files: false,
  notable: true,
};
export const CRONIE = {
  item_id: { kind: "Package", key: { name: "cronie", arch: "x86_64" } },
  display_name: "cronie",
  source_repo: "baseos",
  enabled_units: ["crond.service"],
  owns_enabled_unit: true,
  changed_files: false,
  notable: true,
};
export const PYTHON3_FIREWALL = {
  item_id: {
    kind: "Package",
    key: { name: "python3-firewall", arch: "noarch" },
  },
  display_name: "python3-firewall",
  source_repo: "baseos",
  enabled_units: [],
  owns_enabled_unit: false,
  changed_files: false,
  notable: false,
};
/** Notable for its changed files alone: no enabled unit. */
export const CHRONY_CHANGED = {
  item_id: { kind: "Package", key: { name: "chrony", arch: "x86_64" } },
  display_name: "chrony",
  source_repo: "baseos",
  enabled_units: [],
  owns_enabled_unit: false,
  changed_files: true,
  notable: true,
};

export const NOTICE_BOTH = {
  kind: "notice",
  text: "2 packages that own a unit enabled on the source host are not carried: cronie, firewalld. See the Not carried table in audit-report.md and the # Not carried block in the Containerfile.",
};
