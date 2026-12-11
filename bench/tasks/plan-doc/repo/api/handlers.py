from .router import route


@route('/items')
def items(req):
    return {'items': []}
