class Capture extends AudioWorkletProcessor {
  constructor() {
    super()
    this.frame = new Int16Array(320)
    this.index = 0
  }
  process(inputs) {
    for(const sample of inputs[0][0] || []) {
      this.frame[this.index++] = Math.max(-32768, Math.min(32767, sample * 32768))
      if(this.index === 320) {
        this.port.postMessage(this.frame)
        this.index = 0
      }
    }
    return true
  }
}
registerProcessor('capture', Capture)
