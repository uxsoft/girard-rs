from .middleware import logging_middleware

ROUTES = {}


def route(path):
    def deco(fn):
        ROUTES[path] = logging_middleware(fn)
        return fn
    return deco
