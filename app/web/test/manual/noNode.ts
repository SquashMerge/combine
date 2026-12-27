/** The in-memory ports read fixture files under Node. The manual pages use none of them. */
const none = (): never => { throw new Error('no files here'); };
export const readFileSync = none;
export const resolve = none;
