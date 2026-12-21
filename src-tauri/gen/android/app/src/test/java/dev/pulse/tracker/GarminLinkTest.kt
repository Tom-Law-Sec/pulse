package dev.pulse.tracker

import org.junit.Assert.*
import org.junit.Test

class GarminLinkTest {
    private fun register(service:Int, handle:Int)=GarminLink.buffer(15).put(0).put(1)
        .putLong(GarminLink.CLIENT).putShort(service.toShort()).put(0).put(handle.toByte()).put(0).array()
    @Test fun liveValuesAndIsolation() {
        val sent=mutableListOf<ByteArray>()
        val link=GarminLink({ sent.add(it) }, { error("unexpected file") })
        link.start()
        assertEquals(3,sent.size)
        link.receive(register(6,23))
        link.receive(register(7,24))
        link.receive(byteArrayOf(22,0,95,52))
        assertNull(link.bpm)
        link.receive(byteArrayOf(23,0,95,52))
        link.receive(GarminLink.buffer(9).put(24).putInt(4701).putInt(9000).array())
        assertEquals(95,link.bpm)
        assertEquals(4701,link.steps)
        link.receive(byteArrayOf(23,0,-1,55))
        assertNull(link.bpm)
    }
    @Test fun directoryThenActivity() {
        val saved=mutableListOf<ByteArray>()
        val link=GarminLink({}, { saved.add(it) })
        link.receive(register(1,51))
        link.poll()
        fun file(payload:ByteArray) {
            val size=GarminLink.buffer(8).putShort(5002).putShort(0).putInt(payload.size).array()
            link.receive(byteArrayOf(51)+GarminLink.frame(5000,size))
            val block=GarminLink.buffer(7).put(0).putShort(GarminLink.crc(payload).toShort()).putInt(0).array()+payload
            GarminLink.frame(5004,block).toList().chunked(15).forEach { link.receive(byteArrayOf(51)+it.toByteArray()) }
        }
        val payload=ByteArray(550){ (it%255+1).toByte() }
        val time=(System.currentTimeMillis()/1000-631065600).toInt()
        fun entry(type:Int,ts:Int)=GarminLink.buffer(16).putShort(21).putShort(type.toShort()).putInt(0).putInt(payload.size).putInt(ts).array()
        val directory=entry(0x0480,time-100000)+entry(0x0380,time)+entry(0x0480,time)
        file(directory)
        file(payload)
        assertArrayEquals(payload,saved.single())
        link.poll()
        file(directory)
        assertEquals("Recent activity check complete",link.status)
        assertEquals(0xbb3d,GarminLink.crc("123456789".toByteArray()))
        val corrupt=GarminLink.frame(5004,byteArrayOf(1,2))
        corrupt[2]=9
        assertTrue(runCatching {link.receive(byteArrayOf(51)+corrupt)}.isFailure)
    }
}
