<!-- The map (docs/specs/web.md, "Map"): OpenStreetMap tiles; the server's places as pins,
     clusters as counted markers, areas as circles, segments as lines. A pin or a segment
     opens its stories; a tap anywhere else asks what is near that spot. Popups are Svelte
     components mounted into a node: no server text is ever set as markup. -->
<script lang="ts">
  import * as maplibregl from 'maplibre-gl';
  import 'maplibre-gl/dist/maplibre-gl.css';
  // MapLibre's worker (self-contained), emitted as its own file: bundled, MapLibre would look
  // for it beside its own module and find nothing, and no GL data (areas, segments) would draw.
  import workerUrl from 'maplibre-gl/dist/maplibre-gl-worker.mjs?url';
  import { mount, onDestroy, onMount, unmount } from 'svelte';
  import { ApiError, api, type MapFeature, type PlaceProperties, type SegmentProperties } from './api';
  import PlacePopup from './PlacePopup.svelte';
  import StoryPopup from './StoryPopup.svelte';
  import { locale, t } from './i18n';

  let {
    categories,
    spot,
    onSpot,
  }: {
    /** The categories filter as the server takes it (undefined: all). */
    categories: string | undefined;
    /** The tapped spot, marked on the map. */
    spot: { lat: number; lng: number } | null;
    onSpot: (lat: number, lng: number) => void;
  } = $props();

  let container: HTMLDivElement;
  let map: maplibregl.Map | undefined;
  let status = $state<'loading' | 'ok' | 'zoomIn' | 'unavailable'>('loading');
  let markers: maplibregl.Marker[] = [];
  let spotMarker: maplibregl.Marker | undefined;
  let popup: maplibregl.Popup | undefined;
  let popupContent: ReturnType<typeof mount> | undefined;
  let pending: AbortController | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  /** The map's own layers are added: data can be shown (tiles may still be loading). */
  let ready = $state(false);
  /** The last answer's features: drawn again when the language changes (labels). */
  let shown: MapFeature[] = [];
  let attribution: maplibregl.AttributionControl | undefined;

  const CITY: [number, number] = [106.7, 10.78];

  function circle(center: [number, number], radiusM: number): GeoJSON.Polygon {
    const [lng, lat] = center;
    const ring: [number, number][] = [];
    for (let i = 0; i <= 48; i++) {
      const a = (i / 48) * 2 * Math.PI;
      ring.push([lng + (radiusM * Math.cos(a)) / (111_320 * Math.cos((lat * Math.PI) / 180)), lat + (radiusM * Math.sin(a)) / 110_574]);
    }
    return { type: 'Polygon', coordinates: [ring] };
  }

  function closePopup() {
    popup?.remove();
    popup = undefined;
  }

  function openPopup(at: [number, number], render: (target: HTMLElement) => ReturnType<typeof mount>) {
    closePopup();
    const node = document.createElement('div');
    node.className = 'popup';
    const content = render(node);
    const p = new maplibregl.Popup({ maxWidth: '22rem', focusAfterOpen: false }).setLngLat(at).setDOMContent(node);
    p.on('close', () => {
      if (popupContent === content) {
        void unmount(content);
        popupContent = undefined;
      }
    });
    if (popupContent) void unmount(popupContent);
    popupContent = content;
    popup = p;
    p.addTo(map!);
  }

  function showFeatures(features: MapFeature[]) {
    shown = features;
    for (const m of markers) m.remove();
    markers = [];
    const areas: GeoJSON.Feature[] = [];
    const segments: GeoJSON.Feature[] = [];
    for (const f of features) {
      const p = f.properties;
      if (p.type === 'segment') {
        segments.push(f);
        continue;
      }
      const point = (f.geometry as GeoJSON.Point).coordinates as [number, number];
      const el = document.createElement('button');
      el.type = 'button';
      if (p.type === 'cluster') {
        el.className = 'cluster';
        el.textContent = String(p.places);
        el.setAttribute('aria-label', $t('map.cluster', { count: p.places }));
        el.addEventListener('click', (e) => {
          e.stopPropagation();
          map!.easeTo({ center: point, zoom: Math.min(map!.getZoom() + 2, 16) });
        });
      } else {
        el.className = `pin ${p.kind} ${p.stories[0]?.category ?? ''}`;
        el.setAttribute('aria-label', p.name);
        el.title = `${p.name} · ${$t('place.stories', { count: p.story_count })}`;
        el.addEventListener('click', (e) => {
          e.stopPropagation();
          openPlace(point, p);
        });
        if (p.kind === 'area' && p.radius_m) areas.push({ type: 'Feature', geometry: circle(point, p.radius_m), properties: {} });
      }
      markers.push(new maplibregl.Marker({ element: el }).setLngLat(point).addTo(map!));
    }
    (map!.getSource('areas') as maplibregl.GeoJSONSource).setData({ type: 'FeatureCollection', features: areas });
    (map!.getSource('segments') as maplibregl.GeoJSONSource).setData({ type: 'FeatureCollection', features: segments });
  }

  function openPlace(at: [number, number], p: PlaceProperties) {
    openPopup(at, (target) => mount(PlacePopup, { target, props: { place: p } }));
  }

  async function load() {
    if (!map) return;
    pending?.abort();
    const controller = new AbortController();
    pending = controller;
    const b = map.getBounds();
    const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));
    const bbox: [number, number, number, number] = [
      clamp(b.getWest(), -180, 180), clamp(b.getSouth(), -90, 90), clamp(b.getEast(), -180, 180), clamp(b.getNorth(), -90, 90),
    ];
    status = 'loading';
    try {
      const answer = await api.map(bbox, Math.floor(map.getZoom()), categories, controller.signal);
      if (controller.signal.aborted) return;
      showFeatures(answer.features);
      status = 'ok';
    } catch (err) {
      if (controller.signal.aborted) return;
      if (err instanceof ApiError && err.code === 'area_too_large') {
        showFeatures([]);
        status = 'zoomIn';
      } else {
        console.error('map area', err);
        status = 'unavailable';
      }
    }
  }

  function reload() {
    clearTimeout(timer);
    timer = setTimeout(() => void load(), 200);
  }

  onMount(() => {
    maplibregl.setWorkerUrl(workerUrl);
    map = new maplibregl.Map({
      container,
      center: spot ? [spot.lng, spot.lat] : CITY,
      zoom: spot ? 16 : 11, // the city overview: below zoom 12, the server clusters
      attributionControl: false,
      style: {
        version: 8,
        sources: {
          osm: {
            type: 'raster',
            tiles: ['https://tile.openstreetmap.org/{z}/{x}/{y}.png'],
            tileSize: 256,
            maxzoom: 19,
          },
        },
        layers: [{ id: 'osm', type: 'raster', source: 'osm' }],
      },
    });
    map.addControl(new maplibregl.NavigationControl({ showCompass: false }));
    map.on('load', () => {
      map!.addSource('areas', { type: 'geojson', data: { type: 'FeatureCollection', features: [] } });
      map!.addSource('segments', { type: 'geojson', data: { type: 'FeatureCollection', features: [] } });
      map!.addLayer({ id: 'areas', type: 'fill', source: 'areas', paint: { 'fill-color': '#2563eb', 'fill-opacity': 0.08 } });
      map!.addLayer({ id: 'areas-edge', type: 'line', source: 'areas', paint: { 'line-color': '#2563eb', 'line-opacity': 0.35 } });
      map!.addLayer({ id: 'segments', type: 'line', source: 'segments', paint: { 'line-color': '#dc2626', 'line-width': 5 } });
      map!.on('click', 'segments', (e) => {
        const f = e.features?.[0];
        if (!f) return;
        e.preventDefault();
        const story = f.properties as SegmentProperties;
        openPopup([e.lngLat.lng, e.lngLat.lat], (target) => mount(StoryPopup, { target, props: { story } }));
      });
      map!.on('click', (e) => {
        if (e.defaultPrevented) return; // a segment took it
        // A pin or a cluster took it (their own click handlers act).
        if ((e.originalEvent.target as Element | null)?.closest?.('.maplibregl-marker')) return;
        closePopup();
        onSpot(e.lngLat.lat, e.lngLat.lng);
      });
      map!.on('moveend', reload);
      ready = true;
      void load();
    });
    // For the browser tests (and the curious): the map, to place a tap where a place is.
    (window as unknown as { observeMap?: maplibregl.Map }).observeMap = map;
  });

  // Filters changed: the map asks again (once its layers are there; tiles needn't be).
  $effect(() => {
    void categories;
    if (ready) reload();
  });

  // The language changed: the credit and the markers' labels follow.
  $effect(() => {
    const credit = $t('map.attribution');
    void $locale;
    if (!map) return;
    if (attribution) map.removeControl(attribution);
    attribution = new maplibregl.AttributionControl({ compact: true, customAttribution: credit });
    map.addControl(attribution);
    if (ready) showFeatures(shown);
  });

  // The tapped spot, marked; and kept in view when it comes from a link.
  $effect(() => {
    spotMarker?.remove();
    spotMarker = undefined;
    if (spot && map) {
      const el = document.createElement('div');
      el.className = 'spot';
      spotMarker = new maplibregl.Marker({ element: el }).setLngLat([spot.lng, spot.lat]).addTo(map);
    }
  });

  onDestroy(() => {
    clearTimeout(timer);
    pending?.abort();
    closePopup();
    map?.remove();
  });
</script>

<div class="map" bind:this={container} role="region" aria-label={$t('map.label')} data-status={status}>
  {#if status === 'zoomIn' || status === 'unavailable' || status === 'loading'}
    <p class="status {status}" aria-live="polite">
      {status === 'zoomIn' ? $t('map.zoomIn') : status === 'unavailable' ? $t('map.unavailable') : $t('map.loading')}
    </p>
  {/if}
</div>

<style>
  .map { position: relative; width: 100%; height: 100%; }
  .status {
    position: absolute; z-index: 2; top: 0.5rem; left: 50%; transform: translateX(-50%); margin: 0;
    background: white; padding: 0.3rem 0.7rem; border-radius: 1rem; font-size: 0.85rem; box-shadow: 0 1px 4px #0003;
  }
  .status.loading { opacity: 0.8; }
  .status.unavailable { color: #b91c1c; }
  :global(.cluster) {
    min-width: 2.2rem; height: 2.2rem; border-radius: 1.1rem; border: 2px solid white; background: #1d4ed8;
    color: white; font-weight: 700; cursor: pointer; box-shadow: 0 1px 4px #0005;
  }
  :global(.pin) {
    width: 1.1rem; height: 1.1rem; border-radius: 50%; border: 2px solid white; background: #2563eb;
    cursor: pointer; box-shadow: 0 1px 3px #0006; padding: 0;
  }
  :global(.pin.area) { background: #60a5fa; }
  :global(.pin.traffic), :global(.pin.incident) { background: #dc2626; }
  :global(.pin.weather), :global(.pin.utilities) { background: #d97706; }
  :global(.pin.notice) { background: #7c3aed; }
  :global(.pin.community) { background: #059669; }
  :global(.spot) {
    width: 1rem; height: 1rem; border-radius: 50%; background: #f59e0b; border: 3px solid white;
    box-shadow: 0 0 0 6px #f59e0b55;
  }
  :global(.popup) { max-height: 18rem; overflow-y: auto; }
</style>
