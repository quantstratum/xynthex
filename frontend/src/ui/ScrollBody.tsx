// A ticket's fields over its action bar (QA 88): when the column gives the
// ticket less height than it needs (the IM · Fee rows open at 1440 x 757),
// this box scrolls and the bar under it stays where it is, never over a
// row. It says which of its edges has more past it in `data-more`, for
// the fade that shows there is more to scroll to.

import { useLayoutEffect, useRef, type ReactNode } from 'react';

/**
 * The edges of a scroll box with content past them: "above", "below",
 * both ("above below") or none (""). Half a pixel of rounding is not more.
 */
export function moreEdges(scrollTop: number, clientHeight: number, scrollHeight: number): string {
  const above = scrollTop > 0.5;
  const below = scrollTop + clientHeight < scrollHeight - 0.5;
  return [above ? 'above' : '', below ? 'below' : ''].filter((e) => e !== '').join(' ');
}

export function ScrollBody({
  className,
  children,
}: {
  className: string | undefined;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = ref.current;
    if (el === null) return;
    // Written on the element, not kept in state: a scroll re-renders nothing.
    const mark = () => {
      const more = moreEdges(el.scrollTop, el.clientHeight, el.scrollHeight);
      if (more === '') el.removeAttribute('data-more');
      else el.setAttribute('data-more', more);
    };
    mark();
    el.addEventListener('scroll', mark, { passive: true });
    // The box changes height with the column; its content with what the
    // ticket shows (the estimate rows, a field's problem): each child is
    // watched, and the children again when they change.
    const ro = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(mark);
    const watch = () => {
      if (ro === null) return;
      ro.disconnect();
      ro.observe(el);
      for (const c of el.children) ro.observe(c);
    };
    watch();
    const mo = new MutationObserver(() => {
      watch();
      mark();
    });
    mo.observe(el, { childList: true });
    return () => {
      el.removeEventListener('scroll', mark);
      ro?.disconnect();
      mo.disconnect();
    };
  }, []);
  return (
    <div ref={ref} className={className}>
      {children}
    </div>
  );
}
