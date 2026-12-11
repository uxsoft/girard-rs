function parse(v) {
  const [core, pre] = v.split("+")[0].split("-");
  return { nums: core.split(".").map(Number), pre };
}
function compare(a, b) {
  const x = parse(a), y = parse(b);
  for (let i = 0; i < 3; i++) if (x.nums[i] !== y.nums[i]) return x.nums[i] < y.nums[i] ? -1 : 1;
  if (x.pre === y.pre) return 0;
  return (x.pre || "") < (y.pre || "") ? -1 : 1;
}
module.exports = { compare };
