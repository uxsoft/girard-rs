# deepMerge(a, b)

Returns a new object; neither input is changed.

- Plain objects merge key by key, recursively.
- Arrays concatenate (a's items, then b's).
- Anything else: b's value wins, but `undefined` in b keeps a's value.
