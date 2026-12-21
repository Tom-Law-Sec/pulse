package dev.pulse.tracker

import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

/** Multi-Link (plain ML) wire format documented by Gadgetbridge.
 * Only open our own handles. No global close, write to storage, or change of watch file flags.
 */
internal class GarminLink(
    private val send: (ByteArray) -> Unit,
    private val save: (ByteArray) -> Unit
) {
    companion object {
        const val CLIENT = 0x45534c5550L // PULSE
        const val MAX_FILE = 4 * 1024 * 1024
        fun buffer(n: Int): ByteBuffer = ByteBuffer.allocate(n).order(ByteOrder.LITTLE_ENDIAN)
        fun crc(bytes: ByteArray, initial: Int = 0): Int {
            var c = initial
            for (b in bytes) {
                c = c xor (b.toInt() and 255)
                repeat(8) { c = (c ushr 1) xor (if (c and 1 != 0) 0xa001 else 0) }
            }
            return c
        }
        fun frame(id: Int, body: ByteArray): ByteArray {
            val p = buffer(body.size+4).putShort((body.size+6).toShort()).putShort(id.toShort()).put(body).array()
            val raw = p + buffer(2).putShort(crc(p).toShort()).array()
            val out = ByteArrayOutputStream()
            out.write(0)
            var start = 0
            for (i in raw.indices) {
                if (raw[i].toInt() == 0) {
                    out.write(i-start+1)
                    out.write(raw,start,i-start)
                    start = i+1
                } else if (i-start == 253) {
                    out.write(255)
                    out.write(raw,start,254)
                    start = i+1
                }
            }
            out.write(raw.size-start+1)
            out.write(raw,start,raw.size-start)
            out.write(0)
            return out.toByteArray()
        }
    }

    private val handles = mutableMapOf<Int,Int>()
    private val encoded = ByteArrayOutputStream()
    private val pending = ArrayDeque<Entry>()
    private val done = mutableSetOf<Entry>()
    private data class Entry(val index:Int, val time:Long, val size:Int)
    private var current: Entry? = null
    private var data: ByteBuffer? = null
    private var runningCrc = 0
    private var lastProgress = 0L
    var heartUpdates=0
        private set
    var bpm: Int? = null
        private set
    private fun day()=java.util.Calendar.getInstance().get(java.util.Calendar.DAY_OF_YEAR)
    private var stepDay=0
    private var total: Int? = null
    val steps: Int? get()=total?.takeIf { stepDay==day() }
    var status = "Connecting to activity files"
        private set

    fun start() {
        for (service in listOf(6,7,1)) {
            send(buffer(13).putShort(0).putLong(CLIENT).putShort(service.toShort()).put(0).array())
        }
    }
    fun receive(packet: ByteArray) {
        if (packet.isEmpty()) return
        val b = ByteBuffer.wrap(packet).order(ByteOrder.LITTLE_ENDIAN)
        val h = b.get().toInt() and 255
        if (h == 0) {
            if (packet.size < 14 || b.get().toInt()!=1 || b.long!=CLIENT) return
            val service = b.short.toInt()
            if (service !in listOf(1,6,7)) return
            if (b.get().toInt()!=0) {
                if (service==1) status="Activity files unavailable"
                return
            }
            val key = b.get().toInt() and 255
            if (key==0 || (b.hasRemaining() && b.get().toInt()!=0)) return
            if (key in handles || service in handles.values) return
            handles[key]=service
            if (service==1) status="Waiting for watch"
            return
        }
        when (handles[h]) {
            6 -> if (b.remaining()>=3) { heartUpdates++; bpm=(packet[2].toInt() and 255).takeIf { it in 1..254 } }
            7 -> if (b.remaining()>=8) {
                total=b.int.takeIf { it in 0..300000 }
                stepDay=day()
            }
            1 -> while (b.hasRemaining()) {
                val v = b.get().toInt() and 255
                if (v!=0) {
                    require(encoded.size()<65536)
                    encoded.write(v)
                } else if (encoded.size()>0) {
                    val bytes = encoded.toByteArray()
                    encoded.reset()
                    decode(bytes)
                }
            }
        }
    }
    private fun decode(bytes:ByteArray) {
        val raw = ByteArrayOutputStream()
        var i=0
        while (i<bytes.size) {
            val n=bytes[i++].toInt() and 255
            require(n>0 && i+n-1<=bytes.size)
            raw.write(bytes,i,n-1)
            i+=n-1
            if (n<255 && i<bytes.size) raw.write(0)
        }
        val p=raw.toByteArray()
        val b=ByteBuffer.wrap(p).order(ByteOrder.LITTLE_ENDIAN)
        require(p.size>=6 && (b.short.toInt() and 65535)==p.size && crc(p)==0)
        b.limit(p.size-2)
        when (val id=b.short.toInt() and 65535) {
            5024 -> {
                // Device information response, no owner or hardware identifiers.
                val info=buffer(12).putShort(150).putShort(-1).putInt(-1).putShort(1002).putShort(4096)
                val flags:Byte=if (b.remaining()>=2 && b.short.toInt()/100==1) 1 else 0
                respond(id,info.array()+byteArrayOf(5)+"Pulse".toByteArray()+byteArrayOf(0,0,flags))
            }
            5050 -> {
                // Plain GFDI without notifications, live tracking or any optional services.
                respond(id,byteArrayOf())
                transmit(5050,byteArrayOf(1,0))
            }
            5000 -> if (b.remaining()>=2 && b.short.toInt()==5002 && current!=null) {
                if (b.remaining()<6 || b.get().toInt()!=0 || b.get().toInt()!=0) {
                    status="Watch declined file request"
                    current=null
                    pending.clear()
                    return
                }
                val size=b.int
                require(size in 0..MAX_FILE && data==null)
                if (current?.index!=0) require(current?.size==size)
                data=buffer(size)
                runningCrc=0
                if (size==0) finish()
            }
            5004 -> {
                val dest=checkNotNull(data)
                b.get()
                val expected=b.short.toInt() and 65535
                require(b.int==dest.position() && b.remaining() in 1..dest.remaining())
                val part=ByteArray(b.remaining())
                b.get(part)
                runningCrc=crc(part,runningCrc)
                require(expected==runningCrc)
                dest.put(part)
                lastProgress=System.nanoTime()
                respond(id,buffer(5).put(0).putInt(dest.position()).array())
                if (!dest.hasRemaining()) finish()
            }
            5009 -> respond(id,byteArrayOf())
            else -> respond(id,byteArrayOf(),2)
        }
    }
    private fun respond(id:Int,payload:ByteArray,code:Int=0) {
        transmit(5000,buffer(3).putShort(id.toShort()).put(code.toByte()).array()+payload)
    }
    private fun transmit(id:Int,payload:ByteArray) {
        val h=handles.entries.first { it.value==1 }.key.toByte()
        val f=frame(id,payload)
        for (i in f.indices step 19) send(byteArrayOf(h)+f.copyOfRange(i,minOf(i+19,f.size)))
    }
    fun poll() {
        if (current!=null && System.nanoTime()-lastProgress>45_000_000_000L) {
            status="File transfer stalled. Disconnect and retry."
            return
        }
        if (current==null && 1 in handles.values) request(Entry(0,0,0))
    }
    private fun request(entry:Entry) {
        current=entry
        lastProgress=System.nanoTime()
        status=if(entry.index==0) "Checking recent activities" else "Receiving fitness data"
        transmit(5002,buffer(14).putShort(entry.index.toShort()).putInt(0).put(1).putShort(0).putInt(0).put(0).array())
    }
    private fun finish() {
        val file=checkNotNull(current)
        val contents=checkNotNull(data)
        current=null
        data=null
        if (file.index==0) {
            contents.flip()
            require(contents.remaining()%16==0)
            val now=System.currentTimeMillis()/1000
            val recent=mutableListOf<Entry>()
            while (contents.hasRemaining()) {
                val index=contents.short.toInt() and 65535
                val type=contents.short.toInt() and 65535
                contents.int
                val size=contents.int
                val time=(contents.int.toLong() and 0xffffffffL)+631065600L
                val entry=Entry(index,time,size)
                if (index>0 && (type==0x0480 || type==0x2c80) && size in 14..MAX_FILE && time in (now-86400)..(now+300) && entry !in done)
                    recent.add(entry)
            }
            pending.addAll(recent.distinct().sortedByDescending { it.time }.take(12))
        } else {
            save(contents.array())
            done.add(file)
        }
        if (pending.isEmpty()) status="Recent activity check complete" else request(pending.removeFirst())
    }
}
