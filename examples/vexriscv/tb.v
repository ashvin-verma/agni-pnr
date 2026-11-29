// Self-checking testbench for VexRiscv (LiteX Wishbone variants), RTL or
// gate-level netlist. Bus model is cycle-identical to src/sim/wishbone_harness.rs:
// sample outputs at the falling edge, compute the slave's next state, apply it
// 1 time unit after the rising edge. Memory map: see prog/gen.py.
//   +hex=prog.hex +exp=prog.exp +out=trace.txt [+max=N]
// Prints "CHECK PASS" / "CHECK FAIL <why>".
`timescale 1ns/1ps
module tb;
	reg clk = 0, reset = 1;
	reg i_ack = 0, d_ack = 0, tirq = 0;
	reg [31:0] i_dat = 0, d_dat = 0, ext = 0;
	wire i_cyc, i_stb, i_we, d_cyc, d_stb, d_we;
	wire [29:0] i_adr, d_adr;
	wire [31:0] i_mosi, d_mosi;
	wire [3:0] i_sel, d_sel;
	wire [2:0] i_cti, d_cti;
	wire [1:0] i_bte, d_bte;

	VexRiscv uut (
		.externalResetVector(32'h0), .timerInterrupt(tirq), .softwareInterrupt(1'b0),
		.externalInterruptArray(ext),
		.iBusWishbone_CYC(i_cyc), .iBusWishbone_STB(i_stb), .iBusWishbone_ACK(i_ack),
		.iBusWishbone_WE(i_we), .iBusWishbone_ADR(i_adr), .iBusWishbone_DAT_MISO(i_dat),
		.iBusWishbone_DAT_MOSI(i_mosi), .iBusWishbone_SEL(i_sel), .iBusWishbone_ERR(1'b0),
		.iBusWishbone_CTI(i_cti), .iBusWishbone_BTE(i_bte),
		.dBusWishbone_CYC(d_cyc), .dBusWishbone_STB(d_stb), .dBusWishbone_ACK(d_ack),
		.dBusWishbone_WE(d_we), .dBusWishbone_ADR(d_adr), .dBusWishbone_DAT_MISO(d_dat),
		.dBusWishbone_DAT_MOSI(d_mosi), .dBusWishbone_SEL(d_sel), .dBusWishbone_ERR(1'b0),
		.dBusWishbone_CTI(d_cti), .dBusWishbone_BTE(d_bte),
		.clk(clk), .reset(reset));

	reg [31:0] mem [0:1023];
	reg [31:0] expv [0:255];
	reg [1023:0] hex, expf, out;
	integer f, i, cycle, max, nexp, nres, tcnt, done;
	reg n_iack, n_dack, n_tirq;
	reg [31:0] n_idat, n_ddat, n_ext, a, m;

	always #5 clk = ~clk;

	function [31:0] smask(input [3:0] s);
		smask = {{8{s[3]}}, {8{s[2]}}, {8{s[1]}}, {8{s[0]}}};
	endfunction

	task fin(input [8*40-1:0] why, input ok);
		if (!done) begin
			if (ok) $display("CHECK PASS cycles=%0d results=%0d", cycle, nres);
			else $display("CHECK FAIL %0s cycle=%0d results=%0d", why, cycle, nres);
			$fdisplay(f, "%0d END %0s", cycle, ok ? "PASS" : why);
			done = 1;
		end
	endtask

	initial begin
		for (i = 0; i < 1024; i = i + 1) mem[i] = 0;
		for (i = 0; i < 256; i = i + 1) expv[i] = 32'hxxxxxxxx;
		if (!$value$plusargs("max=%d", max)) max = 20000;
		if (!$value$plusargs("hex=%s", hex) || !$value$plusargs("exp=%s", expf) ||
		    !$value$plusargs("out=%s", out)) begin $display("need +hex +exp +out"); $finish; end
		$readmemh(hex, mem);
		$readmemh(expf, expv);
		nexp = 0;
		while (nexp < 256 && expv[nexp] !== 32'hxxxxxxxx) nexp = nexp + 1;
		f = $fopen(out, "w");
		cycle = 0; nres = 0; tcnt = 0; done = 0;
		repeat (8) @(posedge clk);
		#1 reset = 0;
		while (!done) begin
			@(negedge clk);
			step;
			@(posedge clk);
			#1;
			i_ack = n_iack; i_dat = n_idat; d_ack = n_dack; d_dat = n_ddat;
			tirq = n_tirq; ext = n_ext;
		end
		$fclose(f);
		$finish;
	end

	task step;
		begin
			cycle = cycle + 1;
			n_iack = 0; n_idat = i_dat; n_dack = 0; n_ddat = d_dat;
			n_tirq = tirq; n_ext = ext;
			if (^{i_cyc, i_stb, d_cyc, d_stb} === 1'bx) fin("XControl", 0);
			if (cycle >= max) fin("Timeout", 0);
			// timer countdown
			if (tcnt != 0) begin
				tcnt = tcnt - 1;
				if (tcnt == 0) n_tirq = 1;
			end
			if (i_cyc && i_stb && !i_ack) begin
				n_iack = 1;
				n_idat = i_adr < 1024 ? mem[i_adr] : 32'h0;
				$fdisplay(f, "%0d I %08x", cycle, {i_adr, 2'b0});
			end
			if (d_cyc && d_stb && !d_ack) begin
				n_dack = 1;
				a = {d_adr, 2'b0};
				m = smask(d_sel);
				if (d_we) begin
					$fdisplay(f, "%0d W %08x %08x %x", cycle, a, d_mosi, d_sel);
					if (a < 4096) mem[d_adr] = (mem[d_adr] & ~m) | (d_mosi & m);
					else if (a == 32'h10000000) begin
						if (nres >= nexp) fin("ExtraResult", 0);
						else if (d_mosi !== expv[nres]) begin
							$display("result %0d: got %08x expected %08x", nres, d_mosi, expv[nres]);
							fin("WrongResult", 0);
						end
						nres = nres + 1;
					end else if (a == 32'h20000000) begin
						if (d_mosi == 123456789 && nres == nexp) fin("", 1);
						else begin
							$display("tohost %08x after %0d/%0d results", d_mosi, nres, nexp);
							fin("ToHostFail", 0);
						end
					end else if (a == 32'h30000000) begin
						tcnt = d_mosi;
						if (d_mosi == 0) n_tirq = 0;
					end else if (a == 32'h30000004) n_ext = d_mosi;
				end else begin
					n_ddat = a < 4096 ? mem[d_adr] : 32'h0;
					$fdisplay(f, "%0d R %08x %08x", cycle, a, n_ddat);
				end
			end
		end
	endtask
endmodule
