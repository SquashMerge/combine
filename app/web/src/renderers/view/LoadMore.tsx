import { useLayoutEffect, useRef } from 'react';
import { useVisibilitySite } from './viewEvents';

/** What a View needs to draw its Load more control: the panel owns the loading, the View only draws it. */
export interface ViewPaging {
  state: 'more' | 'loading';
  onLoadMore(): void;
  sentinel?: PageSentinelBinding | undefined;
}

export interface PageSentinelBinding {
  onAppear(): void;
}

export interface RecordCollection {
  node: 'list' | 'table';
  paging: 'button' | 'infinite';
  path: string;
}

const hasOwn = (value: object, name: string): boolean => Object.prototype.hasOwnProperty.call(value, name);

function isObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

/**
 * The first `list` or `table` of the view's root, reached through `stack`, `row` and `section`
 * children only, that draws the panel's records itself: one with its own `items` draws something
 * else. Null when there is none.
 */
export function recordCollection(view: unknown, path = ''): RecordCollection | null {
  if (!isObject(view)) return null;
  const node = hasOwn(view, 'node') ? view['node'] : undefined;
  if (node === 'list' || node === 'table') {
    if (hasOwn(view, 'items')) return null;
    return { node, paging: hasOwn(view, 'paging') && view['paging'] === 'infinite' ? 'infinite' : 'button', path };
  }
  if (node !== 'stack' && node !== 'row' && node !== 'section') return null;
  const children = hasOwn(view, 'children') ? view['children'] : undefined;
  if (!Array.isArray(children)) return null;
  for (const [index, child] of children.entries()) {
    const found = recordCollection(child, `${path}/children/${index}`);
    if (found !== null) return found;
  }
  return null;
}

const APPEAR = { appear: { threshold: 0, dwell_ms: 0 } };

export function PageSentinel({ binding }: { binding: PageSentinelBinding }) {
  const target = useRef<HTMLDivElement>(null);
  const site = useVisibilitySite();
  useLayoutEffect(() => {
    site?.update(target.current, APPEAR, binding.onAppear, binding);
  }, [site, binding]);
  return <div ref={target} className="combine-view__page-sentinel" data-testid="view-page-sentinel" aria-hidden="true" />;
}

/**
 * Loads the next page. While loading it stays focusable: `aria-disabled`, not `disabled`, so the
 * focus the user gave it isn't lost when the page arrives.
 */
export function LoadMore({ paging }: { paging: ViewPaging }) {
  const loading = paging.state === 'loading';
  return (
    <button
      type="button"
      className="combine-view__load-more"
      data-testid="view-load-more"
      aria-disabled={loading ? 'true' : undefined}
      aria-busy={loading ? 'true' : undefined}
      onClick={() => {
        if (!loading) paging.onLoadMore();
      }}
    >
      {loading ? 'Loading…' : 'Load more'}
    </button>
  );
}
