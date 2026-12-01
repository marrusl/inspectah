// Users and Groups in a fleet (convergence spec § 9.2 "Accounts", § 9.3):
// the accounts whose ids differ across the hosts, shown only when there is
// one. Each account's sentence is its fleet notice from the catalog
// (`account_ids_differ`, or `directory_account_ids_differ` for a directory
// account), the one the audit report and the Containerfile print; its ids
// and their hosts are shown beside it as data, since a catalog list names
// three hosts at most.

import type { FleetAccount } from "../../api/types";
import { catalogSentence, type CatalogMessage } from "../../catalog/catalog";

/** The list's heading (spec § 9.3). */
export const FLEET_ACCOUNTS_HEADING = "System accounts with differing ids";

/** The account's fleet notice, as core's `FleetNotice` sends it. */
export function accountNotice(account: FleetAccount): CatalogMessage {
  return {
    kind:
      account.source === "directory"
        ? "directory_account_ids_differ"
        : "account_ids_differ",
    namespace: account.namespace,
    name: account.name,
    ...(account.pinned_id === null ? {} : { pinned_id: account.pinned_id }),
    other_ids: account.other_ids,
    ...(account.directories.length === 0 ? {} : { directories: account.directories }),
  };
}

export function FleetAccounts({ accounts }: { accounts: readonly FleetAccount[] }) {
  if (accounts.length === 0) return null;
  return (
    <section className="aggregate-fleet-accounts" data-testid="fleet-accounts">
      <h2 className="aggregate-fleet-accounts__heading">{FLEET_ACCOUNTS_HEADING}</h2>
      <ul className="aggregate-fleet-accounts__list">
        {accounts.map((account) => (
          <li
            key={`${account.namespace}:${account.name}`}
            data-testid="fleet-account"
            className="aggregate-fleet-accounts__account"
          >
            <p>
              <code>{account.name}</code>
            </p>
            <p data-testid="fleet-account-sentence">{catalogSentence(accountNotice(account))}</p>
            <table className="aggregate-fleet-accounts__ids">
              <caption className="pf-v6-screen-reader">{`Ids of ${account.name}`}</caption>
              <thead>
                <tr>
                  <th scope="col">Other id</th>
                  <th scope="col">Hosts</th>
                </tr>
              </thead>
              <tbody>
                {account.other_ids.map((ids) => (
                  <tr key={ids.id} data-testid="fleet-account-id">
                    <td>{ids.id}</td>
                    <td>{ids.hosts.join(", ")}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </li>
        ))}
      </ul>
    </section>
  );
}
