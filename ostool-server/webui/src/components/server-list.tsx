import { queryKey, useViewFilters } from "@/api/use-view-filters";
import { useEffect, useState, useSyncExternalStore } from "react";
import { admin, account } from "@/api/events";
import type {
  ListFiltersForInput,
  ListPage,
  ManagedUser,
  Rental,
  RentalRequestRow,
} from "@/types/api.generated";
import { ListPagination } from "./list-pagination";

type Rows = {
  users: ManagedUser;
  rentals: Rental;
  rental_requests: RentalRequestRow;
};
/** Server pagination; input stays immediate, search subscriptions are debounced. */
export function useServerList<K extends keyof Rows>(
  view: K,
  search: Omit<ListFiltersForInput, "view" | "page" | "page_size">,
  scope: "admin" | "account" = "admin",
) {
  const store = scope === "account" ? account : admin;
  const [selection, setSelection] = useState({
    key: queryKey(search),
    page: 1,
    size: 20,
  });
  const searchKey = queryKey(search);
  const page = selection.key === searchKey ? selection.page : 1;
  if (selection.key !== searchKey)
    setSelection({ ...selection, key: searchKey, page: 1 });
  const filters = {
    ...search,
    view,
    page,
    page_size: selection.size,
  };
  const identity = useViewFilters(store, "listing", filters);
  const raw = useSyncExternalStore(store.subscribe, () => store.get("listing"));
  const data =
    raw?.query?.view === view
      ? (raw as Omit<ListPage, "items"> & { items: Rows[K][] })
      : undefined;
  const error = useSyncExternalStore(store.subscribe, store.getErrors).listing;
  const ready = !!data && queryKey(data.query) === identity;
  useEffect(() => {
    if (ready && data.page !== page)
      setSelection((old) => ({ ...old, page: data.page }));
  }, [ready, data?.page, page]);
  return {
    rowOffset: data ? (data.page - 1) * data.page_size : 0,
    rows: data?.items ?? [],
    total: data?.total ?? 0,
    error,
    loading: !data && !error,
    updating: !ready && !!data && !error,
    viewKey: data ? queryKey(data.query) : identity,
    footer: (
      <ListPagination
        total={data?.total ?? 0}
        page={data?.page ?? page}
        size={selection.size}
        pending={!ready}
        onPage={(page) => setSelection({ ...selection, page })}
        onSize={(size) => setSelection({ ...selection, page: 1, size })}
      />
    ),
  };
}
