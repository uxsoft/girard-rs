pub struct RingBuffer<T> {
    data: Vec<Option<T>>,
    head: usize,
    len: usize,
}

impl<T> RingBuffer<T> {
    pub fn new(capacity: usize) -> Self {
        Self { data: (0..capacity).map(|_| None).collect(), head: 0, len: 0 }
    }

    pub fn push(&mut self, item: T) {
        let tail = self.head + self.len;
        self.data[tail % self.data.len()] = Some(item);
        if self.len < self.data.len() {
            self.len += 1;
        }
    }

    pub fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        let item = self.data[self.head].take();
        self.head += 1;
        self.len -= 1;
        item
    }

    pub fn len(&self) -> usize {
        self.len
    }
}
