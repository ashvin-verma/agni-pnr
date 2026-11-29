// Differential RTL-vs-netlist testbench for picorv32 (netlist module renamed picorv32_gate).
// 31-instruction prelude defines x1..x31, then random OP-IMM/OP/LUI/SW(x0-based) instructions;
// compares mem_valid/instr/addr/wdata/wstrb/trap every cycle after reset.
`timescale 1ns/1ps
module ptb;
  reg clk = 0, resetn = 0; always #5 clk = ~clk;
  reg mem_ready = 0; reg [31:0] mem_rdata = 0;
  wire v_r, v_g, i_r, i_g, t_r, t_g; wire [31:0] a_r, a_g, w_r, w_g; wire [3:0] s_r, s_g;
  picorv32 r (.clk(clk), .resetn(resetn), .mem_valid(v_r), .mem_instr(i_r), .mem_ready(mem_ready),
    .mem_addr(a_r), .mem_wdata(w_r), .mem_wstrb(s_r), .mem_rdata(mem_rdata), .trap(t_r));
  picorv32_gate g (.clk(clk), .resetn(resetn), .mem_valid(v_g), .mem_instr(i_g), .mem_ready(mem_ready),
    .mem_addr(a_g), .mem_wdata(w_g), .mem_wstrb(s_g), .mem_rdata(mem_rdata), .trap(t_g));
  integer cyc = 0, bad = 0, stores = 0, insns = 0; reg [31:0] x; reg [31:0] fc = 0;
  function [31:0] rinsn(input [31:0] q);
    reg [2:0] f3; begin
      f3 = q[14:12];
      case (q[2:0] % 6)
        0, 1: rinsn = {((f3==1||f3==5) ? {1'b0, q[30] & (f3==5), 5'b0} : q[31:25]), q[24:15], f3, q[11:7], 7'h13}; // OP-IMM
        2: rinsn = {((f3==0||f3==5) ? {1'b0, q[30], 5'b0} : 7'b0), q[24:20], q[19:15], f3, q[11:7], 7'h33};  // OP
        3: rinsn = {q[31:12], q[11:7], 7'h37};                                                             // LUI
        default: rinsn = {5'b0, q[26:25], q[24:20], 5'd0, 3'd2, q[11:9], 2'b00, 7'h23};                     // SW rs2 -> [x0+imm]
      endcase end
  endfunction
  always @(posedge clk) begin
    cyc <= cyc + 1; if (cyc == 5) resetn <= 1;
    mem_ready <= 0;
    if (resetn && v_r && !mem_ready) begin
      x = $random; mem_ready <= 1; if (i_r) fc = fc + 1;
      if (i_r && fc <= 31) mem_rdata <= {fc[11:0] * 12'd37 + 12'd1, 5'd0, 3'd0, fc[4:0], 7'h13}; else mem_rdata <= rinsn(x);
      if (s_r != 0) stores = stores + 1; if (i_r) insns = insns + 1;
    end
    if (cyc > 12 && {v_r,i_r,a_r,w_r,s_r,t_r} !== {v_g,i_g,a_g,w_g,s_g,t_g}) begin
      bad = bad + 1; if (bad < 5) $display("MISMATCH cyc %0d: r %b %h %h %h %b  g %b %h %h %h %b", cyc, v_r, a_r, w_r, s_r, t_r, v_g, a_g, w_g, s_g, t_g);
    end
    if (cyc == 40000) begin $display("cycles=%0d insns=%0d stores=%0d mismatches=%0d trap=%b %s", cyc, insns, stores, bad, t_r, bad ? "DIFF FAIL" : "DIFF PASS"); $finish; end
  end
endmodule
