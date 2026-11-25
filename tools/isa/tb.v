// RTL testbench with the memory model of src/sim/cpu_program.rs: same
// handshake, wait states, protocol and trace format (cycle for cycle).
// +hex=image +out=trace +words=N +wait=N | +randmax=M +seed=S, +alias, +max=N
`timescale 1ns/1ps
module tb;
	reg clk = 0, resetn = 0;
	wire trap, mem_valid, mem_instr;
	reg mem_ready = 0;
	reg [31:0] mem_rdata = 0;
	wire [31:0] mem_addr, mem_wdata;
	wire [3:0] mem_wstrb;

	picorv32 uut (.clk(clk), .resetn(resetn), .trap(trap),
		.mem_valid(mem_valid), .mem_instr(mem_instr), .mem_ready(mem_ready),
		.mem_addr(mem_addr), .mem_wdata(mem_wdata), .mem_wstrb(mem_wstrb),
		.mem_rdata(mem_rdata), .pcpi_wr(1'b0), .pcpi_rd(32'b0), .pcpi_wait(1'b0),
		.pcpi_ready(1'b0), .irq(32'b0));

	reg [31:0] mem [0:65535];
	reg [1023:0] hex, out;
	integer words, waits, randmax, seed, max, f, i, cycle, left, trapped;
	reg alias, isrand, busy, armed, pending, done, was_ready, mmio;
	reg [31:0] rng, paddr, pdata, m;
	reg [3:0] pstrb;

	function [31:0] mask(input [3:0] s);
		mask = {{8{s[3]}}, {8{s[2]}}, {8{s[1]}}, {8{s[0]}}};
	endfunction

	task fin(input [8*16-1:0] v);
		if (!done) begin
			$fdisplay(f, "%0d %0s", cycle, v);
			done = 1;
		end
	endtask

	always #5 clk = ~clk;

	initial begin
		for (i = 0; i < 65536; i = i + 1) mem[i] = 0;
		if (!$value$plusargs("words=%d", words)) words = 16384;
		if (!$value$plusargs("wait=%d", waits)) waits = 0;
		isrand = $value$plusargs("randmax=%d", randmax);
		if (!$value$plusargs("seed=%d", seed)) seed = 1;
		if (!$value$plusargs("max=%d", max)) max = 200000;
		alias = $test$plusargs("alias");
		if (!$value$plusargs("hex=%s", hex) || !$value$plusargs("out=%s", out)) $finish;
		$readmemh(hex, mem);
		f = $fopen(out, "w");
		rng = seed; busy = 0; armed = 0; pending = 0; done = 0; cycle = 0; left = 0; trapped = 0;
		repeat (8) @(posedge clk);
		#1 resetn = 1;
		while (!done) begin
			@(negedge clk);
			step;
			@(posedge clk);
			#1;
			mem_ready = nready;
			mem_rdata = nrdata;
		end
		$fclose(f);
		$finish;
	end

	reg nready;
	reg [31:0] nrdata;
	task step;
		begin
			nready = 0;
			nrdata = mem_rdata;
			if (^{mem_valid, trap} === 1'bx) fin("XControl");
			if (trapped > 0 && !trap) fin("TrapReleased");
			cycle = cycle + 1;
			if (trap) begin
				if (!armed) fin("Trap");
				trapped = trapped + 1;
				if (trapped == 8) fin("Pass");
			end
			if (pending && !trap) begin
				if (!mem_valid) fin("Dropped");
				if (mem_addr !== paddr || mem_wstrb !== pstrb || ((mem_wdata ^ pdata) & mask(pstrb)) !== 0)
					fin("Changed");
			end
			if (mem_valid && ^{mem_addr, mem_wstrb} === 1'bx) fin("XRequest");
			if (mem_valid && mem_addr[1:0] != 0) fin("Unaligned");
			if (mem_valid && mem_ready && !done) begin
				if (mem_wstrb == 0)
					$fdisplay(f, "%0d R %08x %08x 0", cycle - 1, mem_addr, mem_rdata);
				else begin
					$fdisplay(f, "%0d W %08x %08x %x", cycle - 1, mem_addr, mem_wdata & mask(mem_wstrb), mem_wstrb);
					if (^(mem_wdata & mask(mem_wstrb)) === 1'bx) fin("XData");
					if (mem_addr == 32'h24000000) armed = 1;
					if (mem_addr == 32'h20000000) begin
						if ((mem_wdata & mask(mem_wstrb)) == 123456789 && !armed) fin("Pass");
						else fin("Fail");
					end
				end
			end
			was_ready = mem_ready;
			if (isrand) begin
				rng = rng ^ (rng << 13);
				rng = rng ^ (rng >> 17);
				rng = rng ^ (rng << 5);
				nrdata = rng;
			end
			if (mem_valid && !was_ready) begin
				if (!busy) begin
					busy = 1;
					left = isrand ? rng % (randmax + 1) : waits;
				end
				if (left > 0) left = left - 1;
				else begin
					busy = 0;
					nready = 1;
					mmio = mem_addr == 32'h10000000 || mem_addr == 32'h20000000 || mem_addr == 32'h24000000;
					if (mmio) nrdata = 0;
					else if (mem_addr[31:2] >= words && !alias) fin("BadAccess");
					else begin
						i = mem_addr[31:2] % words;
						nrdata = mem[i];
						m = mask(mem_wstrb);
						mem[i] = (mem[i] & ~m) | (mem_wdata & m);
					end
				end
			end else if (!mem_valid) busy = 0;
			paddr = mem_addr; pdata = mem_wdata; pstrb = mem_wstrb;
			pending = mem_valid && !was_ready;
			if (cycle >= max) fin("Timeout");
		end
	endtask
endmodule
