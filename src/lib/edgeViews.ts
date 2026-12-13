import { useEffect, useMemo, useState } from "react";

import { api, type DestinationConfig, type EdgeRecordViews, type UploadRecord } from "./api";

/** Aktar Edge's views, downloads and first view for the records on a
 * destination with Edge (the Mac repo's docs/aktar-edge.md, E1), asked in
 * one call when they change; Rust keeps the answers for a minute. Records
 * elsewhere aren't asked for and stay out of the map. */
export function useEdgeViews(records: UploadRecord[], destinations: DestinationConfig[]) {
  const [views, setViews] = useState<Record<string, EdgeRecordViews>>({});
  const [loading, setLoading] = useState(false);
  const ids = useMemo(() => {
    const withEdge = new Set(destinations.filter((destination) => destination.edge).map((destination) => destination.id));
    return records.filter((record) => withEdge.has(record.destinationId)).map((record) => record.id);
  }, [records, destinations]);
  const key = ids.join("|");
  useEffect(() => {
    if (ids.length === 0) {
      setViews({});
      return;
    }
    let current = true;
    setLoading(true);
    api
      .edgeStats(ids)
      .then((next) => current && setViews(next))
      .catch(() => current && setViews({}))
      .finally(() => current && setLoading(false));
    return () => {
      current = false;
    };
  }, [key]);
  return { views, loading };
}

/** Whether any of these destinations has Edge, so the Views column shows. */
export function anyEdge(destinations: DestinationConfig[]) {
  return destinations.some((destination) => !!destination.edge);
}
