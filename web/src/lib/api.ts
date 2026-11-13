// The Go server's /v1 interface (docs/specs/server-go.md), as the website calls it: same
// origin, nginx adds the API key. Every answer is JSON; an error carries a stable code.
import type { Category } from './i18n';

export interface StoryBrief {
  story_id: number;
  category: Category;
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
  /** Near a spot only. */
  distance_m?: number;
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
  categories: Partial<Record<Category, number>>;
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

/** The categories as the server takes them: all of them is no filter. */
export function categoriesParam(selected: ReadonlySet<Category>, all: readonly Category[]): string | undefined {
  return selected.size === all.length ? undefined : [...selected].join(',');
}

export const api = {
  map: (bbox: [number, number, number, number], zoom: number, categories?: string, signal?: AbortSignal) =>
    get<MapAnswer>('map', { bbox: bbox.map((n) => n.toFixed(5)).join(','), zoom: String(zoom), categories }, signal),
  near: (lat: number, lng: number, radius: number, categories?: string, signal?: AbortSignal) =>
    get<{ stories: Story[] }>('near', { lat: lat.toFixed(6), lng: lng.toFixed(6), radius: String(radius), categories }, signal),
  story: (id: number, signal?: AbortSignal) => get<{ story: Story }>(`stories/${id}`, {}, signal),
  feed: (categories?: string, cursor?: string, signal?: AbortSignal) =>
    get<{ stories: Story[]; next_cursor: string | null }>('feed', { categories, cursor }, signal),
  place: (id: string, signal?: AbortSignal) =>
    get<{ place: PlaceRef & { live_stories: number }; stories: Story[] }>(`places/${encodeURIComponent(id)}`, {}, signal),
};
