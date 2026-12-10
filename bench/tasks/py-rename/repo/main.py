from shop import calc_total
from shop.cart import Cart
from shop.invoice import invoice

c = Cart()
c.add(10)
c.add(5)
print(c.total(), calc_total([1, 2]), invoice([("a", 3.0)])["total"])
