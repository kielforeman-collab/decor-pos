import { useEffect, useRef, useState } from 'react'

/** Touch-friendly signature pad for the till (feature #6, decompile
 * `frmSignature`). Draw with finger/stylus/mouse; exports a PNG
 * data URL (the base64 half is sent as `signature_b64`).
 * Adapted from the mobile PWA pad: same 640x220 canvas, but the
 * canvas is filled white on mount so the stored PNG renders on any
 * background (invoice sheet, dark theme) instead of transparent. */
export default function SignaturePad({
  onChange,
}: {
  onChange: (dataUrl: string | null) => void
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null)
  const drawingRef = useRef(false)
  const [hasInk, setHasInk] = useState(false)

  // White paper, not transparent: the stored PNG must read on the
  // invoice sheet whatever theme the till runs.
  useEffect(() => {
    const canvas = canvasRef.current
    if (!canvas) return
    const ctx = canvas.getContext('2d')
    if (!ctx) return
    ctx.fillStyle = '#fff'
    ctx.fillRect(0, 0, canvas.width, canvas.height)
  }, [])

  function pos(e: React.PointerEvent): { x: number; y: number } {
    const canvas = canvasRef.current!
    const rect = canvas.getBoundingClientRect()
    const scaleX = canvas.width / rect.width
    const scaleY = canvas.height / rect.height
    return { x: (e.clientX - rect.left) * scaleX, y: (e.clientY - rect.top) * scaleY }
  }

  function start(e: React.PointerEvent) {
    e.preventDefault()
    const canvas = canvasRef.current!
    canvas.setPointerCapture(e.pointerId)
    drawingRef.current = true
    const { x, y } = pos(e)
    const ctx = canvas.getContext('2d')!
    ctx.beginPath()
    ctx.moveTo(x, y)
  }

  function move(e: React.PointerEvent) {
    if (!drawingRef.current) return
    e.preventDefault()
    const canvas = canvasRef.current!
    const { x, y } = pos(e)
    const ctx = canvas.getContext('2d')!
    ctx.lineWidth = 2.5
    ctx.lineCap = 'round'
    ctx.strokeStyle = '#111'
    ctx.lineTo(x, y)
    ctx.stroke()
    if (!hasInk) setHasInk(true)
  }

  function end() {
    if (!drawingRef.current) return
    drawingRef.current = false
    onChange(canvasRef.current!.toDataURL('image/png'))
  }

  function clear() {
    const canvas = canvasRef.current!
    const ctx = canvas.getContext('2d')!
    ctx.fillStyle = '#fff'
    ctx.fillRect(0, 0, canvas.width, canvas.height)
    setHasInk(false)
    onChange(null)
  }

  return (
    <div>
      <canvas
        ref={canvasRef}
        className="sig-pad"
        width={640}
        height={220}
        onPointerDown={start}
        onPointerMove={move}
        onPointerUp={end}
        onPointerCancel={end}
        aria-label="Signature pad — sign with your finger or stylus"
      />
      <div className="sig-actions">
        <button type="button" className="sig-clear" onClick={clear} disabled={!hasInk}>
          Clear signature
        </button>
        {!hasInk && <span className="hint">Sign above to capture a signature.</span>}
      </div>
    </div>
  )
}
