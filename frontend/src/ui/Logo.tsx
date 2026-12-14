/**
 * The logo mark (Figma "Logo mark"), inline so it follows the theme
 *: the hexagon in the accent, the X in the primary text colour,
 * dark on the light theme and light on the dark one.
 */
export function Logo({ size }: { size: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 22 22" fill="none" aria-hidden="true">
      <path
        d="M11 1.5L19.2 6.25V15.75L11 20.5L2.8 15.75V6.25L11 1.5Z"
        strokeWidth="1.6"
        strokeLinejoin="round"
        stroke="var(--accent-default)"
      />
      <path
        d="M7 7.5L15 14.5M15 7.5L7 14.5"
        strokeWidth="1.6"
        strokeLinecap="round"
        stroke="var(--text-primary)"
      />
    </svg>
  );
}
