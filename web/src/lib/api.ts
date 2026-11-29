// The Go server's /v1 interface (docs/specs/server-go.md), as the website calls it: same
// origin, nginx adds the API key. Every answer is JSON; an error carries a stable code.
export interface StoryBrief {
  story_id: number;
  /** The full id, `group/name` (docs/specs/categories.md). */
  category: string;
  group: string;
  state: string;
  summary: string;
  last_updated: string;
  expires_at: string;
}

export interface Link {
  title: string | null;
  url: string;
  label: string | null;
  time: string;
}

export interface PlaceRef {
  place_id: string;
  role: string;
  kind: 'point' | 'area';
  name: string;
  address: string;
  radius_m: number | null;
  point: [number, number];
}

export interface Story extends StoryBrief {
  first_seen: string;
  sources: number;
  official: boolean;
  spread: number;
  places: PlaceRef[];
  segment: GeoJSON.LineString | null;
  links: Link[];
}

export interface PlaceProperties {
  type: 'place';
  place_id: string;
  kind: 'point' | 'area';
  radius_m: number | null;
  name: string;
  address: string;
  story_count: number;
  stories: StoryBrief[];
}

export interface SegmentProperties extends StoryBrief {
  type: 'segment';
}

export interface ClusterProperties {
  type: 'cluster';
  places: number;
  stories: number;
  /** Stories per category id. */
  categories: Record<string, number>;
}

export type MapFeature =
  | GeoJSON.Feature<GeoJSON.Point, PlaceProperties>
  | GeoJSON.Feature<GeoJSON.LineString, SegmentProperties>
  | GeoJSON.Feature<GeoJSON.Point, ClusterProperties>;

export interface MapAnswer {
  type: 'FeatureCollection';
  mode: 'places' | 'clusters';
  truncated: boolean;
  features: MapFeature[];
}

/** An answer the server refused, with its code (bad_request, area_too_large, not_found,
 * unauthorized, rate_limited, unavailable). */
export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}

async function get<T>(path: string, params: Record<string, string | undefined>, signal?: AbortSignal): Promise<T> {
  const query = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v !== undefined) query.set(k, v);
  const qs = query.toString();
  const response = await fetch(`/v1/${path}${qs ? `?${qs}` : ''}`, { signal, headers: { Accept: 'application/json' } });
  let body: unknown = null;
  try {
    body = await response.json();
  } catch {
    // An error page (a proxy's, say) has no JSON: its status says enough. A success must be JSON.
    if (response.ok) throw new ApiError(response.status, 'unavailable', 'the answer is not JSON');
  }
  if (!response.ok) {
    const error = (body as { error?: { code?: string; message?: string } } | null)?.error;
    throw new ApiError(response.status, error?.code ?? 'unavailable', error?.message ?? response.statusText);
  }
  return body as T;
}

/** A published category (`/v1/categories`). */
export interface CategoryInfo {
  id: string;
  group: string;
  label_vi: string;
  label_en: string;
  colour: string;
  shown_by_default: boolean;
}

/** What the map and the feed ask for: groups (comma-separated), or categories (full ids,
 * each implying its group). */
export interface Filter {
  groups?: string;
  categories?: string;
}

export const api = {
  map: (bbox: [number, number, number, number], zoom: number, filter: Filter, signal?: AbortSignal) =>
    get<MapAnswer>('map', { bbox: bbox.map((n) => n.toFixed(5)).join(','), zoom: String(zoom), ...filter }, signal),
  story: (id: number, signal?: AbortSignal) => get<{ story: Story }>(`stories/${id}`, {}, signal),
  feed: (filter: Filter, cursor?: string, signal?: AbortSignal) =>
    get<{ stories: Story[]; next_cursor: string | null }>('feed', { ...filter, cursor }, signal),
  place: (id: string, groups: string, signal?: AbortSignal) =>
    get<{ place: PlaceRef & { live_stories: number }; stories: Story[] }>(`places/${encodeURIComponent(id)}`, { groups }, signal),
  categories: (signal?: AbortSignal) => get<{ categories: CategoryInfo[] }>('categories', {}, signal),
};
