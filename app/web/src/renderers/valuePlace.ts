/** On an element that shows a value which can be marked: the value's place in its row or its View. */
export const PLACE_ATTRIBUTE = 'data-value-place';

/** A node's path in a View without the position of its row, which is another one when rows come. */
export const viewPlace = (path: string): string => path.replace(/\/items\/\d+\/item(?=\/|$)/u, '/items');

/** A cell's place in a View's table at this path. */
export const cellPlace = (table: string, column: number): string => `${viewPlace(table)}/columns/${column}`;
