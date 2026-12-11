# Invoices

`GET /v3/invoices/{id}` returns:

```json
{"id": "inv_1", "amounts": {"total": {"value": "12.34", "currency": "EUR"}}}
```

`value` is a decimal string in major units. `/v2/invoice/{id}` was removed.
