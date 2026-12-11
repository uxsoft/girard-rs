class Emitter {
  constructor() { this.listeners = {}; }
  on(event, fn) { (this.listeners[event] ||= []).push(fn); return this; }
  emit(event, ...args) {
    for (const fn of [...(this.listeners[event] || [])]) fn(...args);
  }
}
module.exports = { Emitter };
