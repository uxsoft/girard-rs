def logging_middleware(fn):
    def inner(req):
        print('request', req.get('path'))
        return fn(req)
    return inner
