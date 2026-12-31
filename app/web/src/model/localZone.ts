/** The reader's time zone at an instant, in minutes east of UTC. */
export const localZone = (instantMs: number): number => -new Date(instantMs).getTimezoneOffset();
