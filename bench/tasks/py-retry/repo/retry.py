def retry(attempts, exceptions=(Exception,), base_delay=0.01, sleep=None):
    """Retries the wrapped function on `exceptions`, up to `attempts` calls in all.

    Waits base_delay * 2**n seconds before retry n (n = 0, 1, ...), using
    `sleep` (default time.sleep). Other exceptions propagate at once. After the
    last attempt, the last exception is raised. Keeps the function's __name__.
    """
    raise NotImplementedError
